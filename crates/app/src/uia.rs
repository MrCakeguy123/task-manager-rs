//! Describes the interface to screen readers and other assistive tools (UI Automation).
//!
//! The app draws everything itself, so Windows would otherwise see one empty window. The tree
//! mirrors the areas the widgets registered in the last pass.

// Windows' own names for its constants.
#![allow(non_upper_case_globals)]

use std::sync::{Arc, Mutex};

use windows::core::{implement, IUnknown, Interface, Result, BOOL, BSTR, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::gfx::Rect;
use crate::ui::{Hit, Role};

/// Asks the window to click (0), focus (1) an element; the ID is in LPARAM.
pub const APP_UIA: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 6;

#[derive(Default)]
struct State {
    hwnd: isize,
    scale: f32,
    nodes: Vec<Hit>,
    focus: u64,
    title: String,
    edit: String,
}

#[derive(Clone, Default)]
pub struct Tree(Arc<Mutex<State>>);

impl Tree {
    /// Called after a pass. Tells listening tools when the focus moved or the page changed.
    pub fn update(&self, hwnd: HWND, scale: f32, hits: &[Hit], focus: u64, title: &str, edit: &str) {
        let (moved, page) = {
            let Ok(mut s) = self.0.lock() else { return };
            let top = hits.iter().map(|h| h.layer).max().unwrap_or(0);
            let r = (s.focus != focus && focus != 0, s.title != title);
            s.hwnd = hwnd.0 as isize;
            s.scale = scale;
            s.nodes = hits.iter().filter(|h| h.layer == top && h.role != Role::Pane && h.r.w > 0.0 && h.r.h > 0.0 && !h.name.is_empty()).cloned().collect();
            s.focus = focus;
            s.title = title.into();
            s.edit = edit.into();
            r
        };
        unsafe {
            if page {
                let root: IRawElementProviderSimple = Root { tree: self.clone() }.into();
                let _ = UiaRaiseStructureChangedEvent(&root, StructureChangeType_ChildrenInvalidated, std::ptr::null_mut(), 0);
            }
            if moved {
                let e: IRawElementProviderSimple = Element { tree: self.clone(), id: focus }.into();
                let _ = UiaRaiseAutomationEvent(&e, UIA_AutomationFocusChangedEventId);
            }
        }
    }

    pub fn root(&self) -> IRawElementProviderSimple {
        Root { tree: self.clone() }.into()
    }

    fn read<R>(&self, f: impl FnOnce(&State) -> R) -> Result<R> {
        self.0.lock().map(|s| f(&s)).map_err(|_| gone())
    }

    fn element(&self, id: u64) -> IRawElementProviderFragment {
        Element { tree: self.clone(), id }.into()
    }

    fn fragment_root(&self) -> IRawElementProviderFragmentRoot {
        Root { tree: self.clone() }.into()
    }
}

/// Is any assistive tool connected? Keeping the tree up to date costs a little otherwise.
pub fn listening() -> bool {
    unsafe { UiaClientsAreListening() }.as_bool()
}

fn gone() -> windows::core::Error {
    windows::core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32).into()
}

/// "Nothing here" in COM terms: success with a null pointer.
fn none<T>() -> Result<T> {
    Err(windows::core::Error::empty())
}

fn runtime_id(parts: &[i32]) -> Result<*mut SAFEARRAY> {
    unsafe {
        let a = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
        if a.is_null() {
            return Err(gone());
        }
        for (i, p) in parts.iter().enumerate() {
            SafeArrayPutElement(a, &(i as i32), (p as *const i32).cast())?;
        }
        Ok(a)
    }
}

fn on_screen(s: &State, r: Rect) -> UiaRect {
    let mut p = POINT::default();
    unsafe {
        let _ = ClientToScreen(HWND(s.hwnd as *mut _), &mut p);
    }
    let k = s.scale as f64;
    UiaRect { left: p.x as f64 + r.x as f64 * k, top: p.y as f64 + r.y as f64 * k, width: r.w as f64 * k, height: r.h as f64 * k }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot)]
struct Root {
    tree: Tree,
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }
    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        none()
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        match id {
            UIA_NamePropertyId => self.tree.read(|s| VARIANT::from(BSTR::from(format!("Task Manager - {}", s.title).as_str()))),
            UIA_ControlTypePropertyId => Ok(VARIANT::from(UIA_WindowControlTypeId.0)),
            _ => Ok(VARIANT::default()),
        }
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        let h = self.tree.read(|s| s.hwnd)?;
        unsafe { UiaHostProviderFromHwnd(HWND(h as *mut _)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let id = self.tree.read(|s| match d {
            NavigateDirection_FirstChild => s.nodes.first().map(|n| n.id),
            NavigateDirection_LastChild => s.nodes.last().map(|n| n.id),
            _ => None,
        })?;
        id.map(|i| self.tree.element(i)).map_or_else(none, Ok)
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // Windows supplies the ID of the window itself.
        Ok(std::ptr::null_mut())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect::default())
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(self.tree.fragment_root())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let id = self.tree.read(|s| {
            s.nodes.iter().rev().find(|n| {
                let r = on_screen(s, n.r);
                x >= r.left && x < r.left + r.width && y >= r.top && y < r.top + r.height
            }).map(|n| n.id)
        })?;
        id.map(|i| self.tree.element(i)).map_or_else(none, Ok)
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let id = self.tree.read(|s| s.nodes.iter().find(|n| n.id == s.focus).map(|n| n.id))?;
        id.map(|i| self.tree.element(i)).map_or_else(none, Ok)
    }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider, IToggleProvider, ISelectionItemProvider, IValueProvider)]
struct Element {
    tree: Tree,
    id: u64,
}

impl Element {
    fn node(&self) -> Result<Hit> {
        let id = self.id;
        self.tree.read(|s| s.nodes.iter().find(|n| n.id == id).cloned())?.ok_or_else(gone)
    }
    fn ask(&self, what: usize) -> Result<()> {
        self.node()?;
        let h = self.tree.read(|s| s.hwnd)?;
        unsafe { PostMessageW(Some(HWND(h as *mut _)), APP_UIA, WPARAM(what), LPARAM(self.id as isize)) }
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }
    fn GetPatternProvider(&self, p: UIA_PATTERN_ID) -> Result<IUnknown> {
        let role = self.node()?.role;
        let me = |b: bool| if b { Ok(()) } else { none() };
        match p {
            UIA_InvokePatternId => me(matches!(role, Role::Button | Role::Link | Role::Header))?,
            UIA_TogglePatternId => me(role == Role::Check)?,
            UIA_SelectionItemPatternId => me(matches!(role, Role::Row | Role::Tab))?,
            UIA_ValuePatternId => me(role == Role::Edit)?,
            _ => return none(),
        }
        let e: IRawElementProviderSimple = Element { tree: self.tree.clone(), id: self.id }.into();
        match p {
            UIA_InvokePatternId => e.cast::<IInvokeProvider>()?.cast(),
            UIA_TogglePatternId => e.cast::<IToggleProvider>()?.cast(),
            UIA_SelectionItemPatternId => e.cast::<ISelectionItemProvider>()?.cast(),
            _ => e.cast::<IValueProvider>()?.cast(),
        }
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let n = self.node()?;
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from(BSTR::from(n.name.as_str())),
            UIA_HelpTextPropertyId if !n.detail.is_empty() => VARIANT::from(BSTR::from(n.detail.as_str())),
            UIA_AutomationIdPropertyId => VARIANT::from(BSTR::from(format!("{:x}", n.id).as_str())),
            UIA_ControlTypePropertyId => VARIANT::from(
                match n.role {
                    Role::Button => UIA_ButtonControlTypeId,
                    Role::Tab => UIA_TabItemControlTypeId,
                    Role::Check => UIA_CheckBoxControlTypeId,
                    Role::Edit => UIA_EditControlTypeId,
                    Role::Row => UIA_DataItemControlTypeId,
                    Role::Header => UIA_HeaderItemControlTypeId,
                    Role::Link => UIA_HyperlinkControlTypeId,
                    Role::Text | Role::Pane => UIA_TextControlTypeId,
                }
                .0,
            ),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(!matches!(n.role, Role::Text)),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(self.tree.read(|s| s.focus == n.id)?),
            UIA_IsEnabledPropertyId | UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if d == NavigateDirection_Parent {
            return self.tree.fragment_root().cast();
        }
        let me = self.id;
        let id = self.tree.read(|s| {
            let i = s.nodes.iter().position(|n| n.id == me)?;
            match d {
                NavigateDirection_NextSibling => s.nodes.get(i + 1),
                NavigateDirection_PreviousSibling => i.checked_sub(1).and_then(|i| s.nodes.get(i)),
                _ => None,
            }
            .map(|n| n.id)
        })?;
        id.map(|i| self.tree.element(i)).map_or_else(none, Ok)
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        runtime_id(&[UiaAppendRuntimeId as i32, self.id as i32, (self.id >> 32) as i32])
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let r = self.node()?.r;
        self.tree.read(|s| on_screen(s, r))
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        self.ask(1)
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(self.tree.fragment_root())
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.ask(0)
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        self.ask(0)
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(if self.node()?.on { ToggleState_On } else { ToggleState_Off })
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.ask(0)
    }
    fn AddToSelection(&self) -> Result<()> {
        self.ask(0)
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        Ok(())
    }
    fn IsSelected(&self) -> Result<BOOL> {
        Ok(self.node()?.on.into())
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, _: &PCWSTR) -> Result<()> {
        // Typing into the focused box is the supported way to change it.
        self.ask(1)
    }
    fn Value(&self) -> Result<BSTR> {
        self.tree.read(|s| BSTR::from(s.edit.as_str()))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::rect;

    fn hit(id: u64, role: Role, name: &str, layer: u8) -> Hit {
        Hit { id, r: rect(id as f32 * 10.0, 0.0, 10.0, 10.0), layer, role, name: name.into(), detail: String::new(), on: id == 2, reach: None }
    }

    #[test]
    fn the_tree_can_be_walked_and_read() {
        let t = Tree::default();
        let hits = [hit(1, Role::Button, "One", 0), hit(9, Role::Pane, "", 0), hit(2, Role::Check, "Two", 0), hit(3, Role::Row, "Three", 0)];
        t.update(HWND::default(), 1.0, &hits, 2, "Processes", "");
        let root: IRawElementProviderFragment = t.root().cast().unwrap();
        unsafe {
            let a = root.Navigate(NavigateDirection_FirstChild).unwrap();
            let b = a.Navigate(NavigateDirection_NextSibling).unwrap();
            let s: IRawElementProviderSimple = b.cast().unwrap();
            assert_eq!(s.GetPropertyValue(UIA_NamePropertyId).unwrap().to_string(), "Two");
            let g: IToggleProvider = s.GetPatternProvider(UIA_TogglePatternId).unwrap().cast().unwrap();
            assert_eq!(g.ToggleState().unwrap(), ToggleState_On);
            assert!(s.GetPatternProvider(UIA_InvokePatternId).is_err());
            let c = b.Navigate(NavigateDirection_NextSibling).unwrap();
            assert!(c.Navigate(NavigateDirection_NextSibling).is_err());
            assert!(c.Navigate(NavigateDirection_Parent).is_ok());
            let f: IRawElementProviderFragmentRoot = root.cast().unwrap();
            let focus: IRawElementProviderSimple = f.GetFocus().unwrap().cast().unwrap();
            assert_eq!(focus.GetPropertyValue(UIA_NamePropertyId).unwrap().to_string(), "Two");
        }
    }

    #[test]
    fn a_dialog_hides_what_is_behind_it() {
        let t = Tree::default();
        t.update(HWND::default(), 1.0, &[hit(1, Role::Button, "Behind", 0), hit(4, Role::Button, "OK", 1)], 0, "", "");
        t.read(|s| assert_eq!(s.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["OK"])).unwrap();
    }
}
