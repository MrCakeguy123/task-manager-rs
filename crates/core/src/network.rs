//! Network adapters: throughput, addresses and Wi-Fi details.

use std::collections::HashMap;
use std::time::Instant;

use windows::Win32::Foundation::{HANDLE, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetAdaptersAddresses, GetIfTable2, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::NetworkManagement::WiFi::{
    WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, WLAN_INTERFACE_INFO_LIST,
    WLAN_INTF_OPCODE, wlan_interface_state_connected,
};
use windows::Win32::Networking::NetworkListManager::{INetworkConnection, INetworkListManager, NetworkListManager};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};

use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

use crate::util::from_wide;

/// `wlan_intf_opcode_realtime_connection_quality`, which the `windows` crate does not have yet.
const REALTIME_QUALITY: WLAN_INTF_OPCODE = WLAN_INTF_OPCODE(19);

/// Start of `WLAN_REALTIME_CONNECTION_QUALITY`.
#[repr(C)]
struct RealtimeQuality {
    phy: i32,
    link_quality: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetKind {
    #[default]
    Ethernet,
    WiFi,
    Bluetooth,
    Cellular,
    /// VPN tunnels and virtual switches.
    Virtual,
}

impl NetKind {
    pub fn label(self) -> &'static str {
        match self {
            NetKind::Ethernet => "Ethernet",
            NetKind::WiFi => "Wi-Fi",
            NetKind::Bluetooth => "Bluetooth",
            NetKind::Cellular => "Cellular",
            NetKind::Virtual => "Virtual",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NetSample {
    pub luid: u64,
    pub kind: NetKind,
    /// Connection name, e.g. "Ethernet 2".
    pub name: String,
    pub adapter: String,
    pub up: bool,
    pub send_bps: f64,
    pub recv_bps: f64,
    pub sent_total: u64,
    pub recv_total: u64,
    pub link_bps: u64,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub ssid: Option<String>,
    pub signal: Option<u32>,
    pub wifi_type: Option<&'static str>,
}

struct Wifi {
    network: String,
    signal: Option<u32>,
    standard: Option<&'static str>,
}

pub struct NetMonitor {
    last: HashMap<u64, (u64, u64)>,
    last_at: Option<Instant>,
    addrs: HashMap<u64, (Vec<String>, Vec<String>)>,
    wifi: HashMap<u128, Wifi>,
    wlan: Option<HANDLE>,
    tick: u32,
}

unsafe impl Send for NetMonitor {}

impl NetMonitor {
    pub fn new() -> Self {
        let mut m = Self { last: HashMap::new(), last_at: None, addrs: HashMap::new(), wifi: HashMap::new(), wlan: None, tick: 0 };
        m.sample();
        m
    }

    /// Rates are bytes per second.
    pub fn sample(&mut self) -> Vec<NetSample> {
        if self.tick.is_multiple_of(10) {
            self.addrs = addresses();
            self.refresh_wifi();
        }
        self.tick = self.tick.wrapping_add(1);
        let now = Instant::now();
        let dt = self.last_at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.last_at = Some(now);
        let mut out = Vec::new();
        unsafe {
            let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
            if GetIfTable2(&mut table) != NO_ERROR {
                return out;
            }
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
            for r in rows {
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                let (hardware, filter, endpoint) = (flags & 1 != 0, flags & 2 != 0, flags & 0x80 != 0);
                let luid = r.InterfaceLuid.Value;
                let up = r.OperStatus == IfOperStatusUp;
                let ips = self.addrs.get(&luid);
                // 169.254.x.x means the adapter never got an address.
                let has_ip = ips.is_some_and(|a| a.0.iter().any(|ip| !ip.starts_with("169.254.")));
                let description = from_wide(&r.Description);
                // Hardware adapters always show. Virtual ones show while they carry an address (VPNs).
                let tunnel = matches!(r.Type, 53 | 131 | 23 | 6) && !hardware && up && has_ip;
                if filter || endpoint || r.Type == 24 || !(hardware || tunnel) {
                    continue;
                }
                let kind = match r.Type {
                    71 => NetKind::WiFi,
                    243 | 244 => NetKind::Cellular,
                    _ if description.contains("Bluetooth") => NetKind::Bluetooth,
                    _ if !hardware => NetKind::Virtual,
                    _ => NetKind::Ethernet,
                };
                // The Bluetooth network adapter is always listed and almost never in use.
                if kind == NetKind::Bluetooth && !up {
                    continue;
                }
                let (send_bps, recv_bps) = match self.last.get(&luid) {
                    Some((i, o)) if dt > 0.0 => {
                        (r.OutOctets.saturating_sub(*o) as f64 / dt, r.InOctets.saturating_sub(*i) as f64 / dt)
                    }
                    _ => (0.0, 0.0),
                };
                self.last.insert(luid, (r.InOctets, r.OutOctets));
                let wifi = self.wifi.get(&r.InterfaceGuid.to_u128());
                out.push(NetSample {
                    luid,
                    kind,
                    name: from_wide(&r.Alias),
                    adapter: description,
                    up,
                    send_bps,
                    recv_bps,
                    sent_total: r.OutOctets,
                    recv_total: r.InOctets,
                    link_bps: if up { r.TransmitLinkSpeed.max(r.ReceiveLinkSpeed) } else { 0 },
                    ipv4: ips.map(|a| a.0.clone()).unwrap_or_default(),
                    ipv6: ips.map(|a| a.1.clone()).unwrap_or_default(),
                    ssid: wifi.map(|w| w.network.clone()).filter(|n| !n.is_empty()),
                    signal: wifi.and_then(|w| w.signal),
                    wifi_type: wifi.and_then(|w| w.standard),
                });
            }
            FreeMibTable(table.cast());
        }
        out.sort_by_key(|n| (!n.up, n.kind as u8, n.luid));
        out
    }

    /// Signal and standard of each Wi-Fi connection.
    ///
    /// The usual query for the current connection also returns the access point, which reveals the
    /// PC's location: Windows then shows a permission prompt over the whole screen. This one does
    /// not need that permission. The network's name comes from the network list instead.
    fn refresh_wifi(&mut self) {
        self.wifi.clear();
        let mut names = None;
        unsafe {
            if self.wlan.is_none() {
                let (mut ver, mut h) = (0u32, HANDLE::default());
                if WlanOpenHandle(2, None, &mut ver, &mut h) != 0 {
                    return;
                }
                self.wlan = Some(h);
            }
            let Some(h) = self.wlan else { return };
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(h, None, &mut list) != 0 || list.is_null() {
                return;
            }
            let n = (*list).dwNumberOfItems as usize;
            for i in std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n) {
                if i.isState != wlan_interface_state_connected {
                    continue;
                }
                let id = i.InterfaceGuid.to_u128();
                let network = names.get_or_insert_with(network_names).get(&id).cloned().unwrap_or_default();
                let mut w = Wifi { network, signal: None, standard: None };
                // Windows 11 before 24H2 does not know this query; the name still shows then.
                let (mut size, mut data) = (0u32, std::ptr::null_mut());
                let st = WlanQueryInterface(h, &i.InterfaceGuid, REALTIME_QUALITY, None, &mut size, &mut data, None);
                if !data.is_null() {
                    if st == 0 && size as usize >= std::mem::size_of::<RealtimeQuality>() {
                        let q = &*(data as *const RealtimeQuality);
                        w.signal = Some(q.link_quality.min(100));
                        w.standard = Some(standard(q.phy));
                    }
                    WlanFreeMemory(data);
                }
                self.wifi.insert(id, w);
            }
            WlanFreeMemory(list.cast());
        }
    }
}

/// Name of a `DOT11_PHY_TYPE`.
fn standard(phy: i32) -> &'static str {
    match phy {
        4 => "802.11a",
        5 => "802.11b",
        6 => "802.11g",
        7 => "802.11n",
        8 => "802.11ac",
        10 => "802.11ax",
        11 => "802.11be",
        _ => "802.11",
    }
}

/// Names of the connected networks by adapter. For Wi-Fi this is normally the network's SSID.
fn network_names() -> HashMap<u128, String> {
    let mut out = HashMap::new();
    let mut read = || -> windows::core::Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let m: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
            let e = m.GetNetworkConnections()?;
            loop {
                let mut c: [Option<INetworkConnection>; 1] = [None];
                let mut got = 0u32;
                e.Next(&mut c, Some(&mut got))?;
                let Some(c) = c[0].take().filter(|_| got == 1) else { return Ok(()) };
                out.insert(c.GetAdapterId()?.to_u128(), String::from_utf16_lossy(&c.GetNetwork()?.GetName()?));
            }
        }
    };
    let _ = read();
    out
}

impl Drop for NetMonitor {
    fn drop(&mut self) {
        if let Some(h) = self.wlan.take() {
            unsafe {
                WlanCloseHandle(h, None);
            }
        }
    }
}

fn addresses() -> HashMap<u64, (Vec<String>, Vec<String>)> {
    let mut map: HashMap<u64, (Vec<String>, Vec<String>)> = HashMap::new();
    let mut size = 32 * 1024u32;
    for _ in 0..3 {
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let st = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(first), &mut size) };
        if st == 111 {
            continue;
        }
        if st != 0 {
            break;
        }
        unsafe {
            let mut a = first as *const IP_ADAPTER_ADDRESSES_LH;
            while !a.is_null() {
                let e = map.entry((*a).Luid.Value).or_default();
                let mut u = (*a).FirstUnicastAddress;
                while !u.is_null() {
                    let sa = (*u).Address.lpSockaddr;
                    if !sa.is_null() {
                        if (*sa).sa_family == AF_INET {
                            let v = (*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr;
                            e.0.push(std::net::Ipv4Addr::from(u32::from_be(v)).to_string());
                        } else if (*sa).sa_family == AF_INET6 {
                            let v = (*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte;
                            e.1.push(std::net::Ipv6Addr::from(v).to_string());
                        }
                    }
                    u = (*u).Next;
                }
                a = (*a).Next;
            }
        }
        break;
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_pc_has_a_working_adapter() {
        let mut m = NetMonitor::new();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(m.sample().iter().any(|n| n.up && !n.ipv4.is_empty() && n.link_bps > 0));
    }

    #[test]
    fn connected_networks_have_names() {
        assert!(network_names().values().any(|n| !n.is_empty()));
    }
}
