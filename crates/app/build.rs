//! Embeds version information, the manifest and the Task Manager icon.
//!
//! The icon is taken from this computer's own Taskmgr.exe while building, so the project does not
//! contain a copy of it. Builds that are passed on set TASKMGR_RS_OWN_ICON and get the project's own
//! icon instead. The running program reads the original from the Windows it runs on either way.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=TASKMGR_RS_OWN_ICON");
    println!("cargo:rerun-if-changed=../../assets/app.ico");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("app.ico");
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let own = std::env::var_os("TASKMGR_RS_OWN_ICON").is_some();
    let found = ["SystemResources\\Taskmgr.exe.mun", "System32\\Taskmgr.exe"]
        .iter()
        .find_map(|p| std::fs::read(Path::new(&windows).join(p)).ok().and_then(|f| first_icon(&f)));
    let mut r = winresource::WindowsResource::new();
    if own {
        r.set_icon("../../assets/app.ico");
    } else if let Some(i) = found {
        std::fs::write(&ico, i).unwrap();
        r.set_icon(ico.to_str().unwrap());
    } else {
        println!("cargo:warning=no icon found in Taskmgr.exe; the program gets the default one");
    }
    r.set("FileDescription", "Task Manager");
    r.set("ProductName", "Task Manager RS");
    r.set("CompanyName", "Task Manager RS");
    r.set_manifest(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency><dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly></dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
  </windowsSettings></application>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
</assembly>"#,
    );
    r.compile().expect("resources");
}

fn u16_at(b: &[u8], o: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?) as usize)
}
fn u32_at(b: &[u8], o: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize)
}

/// The first icon group of a program file as an .ico file.
fn first_icon(pe: &[u8]) -> Option<Vec<u8>> {
    let nt = u32_at(pe, 0x3C)?;
    let sections = u16_at(pe, nt + 6)?;
    let optional = nt + 24;
    let table = optional + u16_at(pe, nt + 20)?;
    // Data directory 2 is the resource tree; its place depends on 32 or 64 bit.
    let dirs = optional + if u16_at(pe, optional)? == 0x20B { 112 } else { 96 };
    let rva = u32_at(pe, dirs + 16)?;
    let offset = |rva: usize| {
        (0..sections).find_map(|i| {
            let s = table + i * 40;
            let (size, va, raw) = (u32_at(pe, s + 8)?.max(u32_at(pe, s + 16)?), u32_at(pe, s + 12)?, u32_at(pe, s + 20)?);
            (rva >= va && rva < va + size).then(|| rva - va + raw)
        })
    };
    let root = offset(rva)?;
    let entries = |dir: usize| -> Vec<(usize, usize)> {
        let n = u16_at(pe, dir + 12).unwrap_or(0) + u16_at(pe, dir + 14).unwrap_or(0);
        (0..n).filter_map(|i| Some((u32_at(pe, dir + 16 + i * 8)?, u32_at(pe, dir + 20 + i * 8)? & 0x7FFF_FFFF))).collect()
    };
    let data = |leaf: usize| -> Option<&[u8]> {
        let lang = entries(root + leaf).first()?.1;
        let (at, len) = (offset(u32_at(pe, root + lang)?)?, u32_at(pe, root + lang + 4)?);
        pe.get(at..at + len)
    };
    let kind = |id: usize| entries(root).into_iter().find(|e| e.0 == id).map(|e| entries(root + e.1));
    let (images, groups) = (kind(3)?, kind(14)?);
    let group = data(groups.first()?.1)?;
    let n = u16_at(group, 4)?;
    let mut head = group[..6].to_vec();
    let mut body = Vec::new();
    for i in 0..n {
        let e = group.get(6 + i * 14..6 + i * 14 + 14)?;
        let id = u16_at(e, 12)?;
        let img = data(images.iter().find(|x| x.0 == id)?.1)?;
        head.extend_from_slice(&e[..8]);
        head.extend_from_slice(&(img.len() as u32).to_le_bytes());
        head.extend_from_slice(&((6 + n * 16 + body.len()) as u32).to_le_bytes());
        body.extend_from_slice(img);
    }
    head.extend(body);
    Some(head)
}
