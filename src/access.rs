// Tells screen readers what's on the notch and lets them press its buttons (UI Automation).
use crate::app::{with_app, App};
use crate::draw::{rect, Id, Item, Rect};
use crate::native;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;

// The window itself (None) or one thing drawn on it.
#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot, IInvokeProvider, IRangeValueProvider)]
struct Node(HWND, Option<Id>);

pub fn answer(hwnd: HWND, w: WPARAM, l: LPARAM) -> LRESULT {
    let root: IRawElementProviderSimple = Node(hwnd, None).into();
    unsafe { UiaReturnRawElementProvider(hwnd, w, l, &root) }
}

fn gone() -> Error { Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)) }

fn number(id: Id) -> i32 {
    match id {
        Id::Text(i) => 1000 + i as i32,
        Id::Chip(i) => 100_000 + i as i32,
        Id::Remove(i) => 200_000 + i as i32,
        Id::Prev => 1, Id::Play => 2, Id::Next => 3, Id::Seek => 4, Id::Volume => 5, Id::Brightness => 6,
        Id::TimerLess => 7, Id::TimerMore => 8, Id::TimerStart => 9, Id::TimerCancel => 10, Id::ActivityClose => 11,
    }
}

fn on_screen(a: &App, r: Rect) -> UiaRect {
    let at = |v: f32| v as f64 * a.scale;
    UiaRect { left: a.at.0 as f64 + at(r.x), top: a.at.1 as f64 + at(r.y), width: at(r.w), height: at(r.h) }
}

impl Node_Impl {
    fn item(&self) -> Result<Item> {
        with_app(|a| a.items.iter().find(|i| Some(i.id) == self.1).cloned()).flatten().ok_or_else(gone)
    }
    fn node(&self, id: Option<Id>) -> IRawElementProviderFragment { Node(self.0, id).into() }
}

impl IRawElementProviderSimple_Impl for Node_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> { Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading) }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let fits = match self.1 {
            None | Some(Id::Text(_) | Id::Chip(_)) => false,
            Some(Id::Seek | Id::Volume | Id::Brightness) => pattern == UIA_RangeValuePatternId,
            Some(_) => pattern == UIA_InvokePatternId,
        };
        if fits { Ok(self.to_interface()) } else { Err(Error::empty()) }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let Some(id) = self.1 else {
            return Ok(if property == UIA_NamePropertyId { "TinyNotch".into() } else if property == UIA_ControlTypePropertyId { UIA_PaneControlTypeId.0.into() } else { VARIANT::default() });
        };
        let item = self.item()?;
        Ok(match property {
            UIA_NamePropertyId => item.name.as_str().into(),
            UIA_AutomationIdPropertyId => format!("{id:?}").as_str().into(),
            UIA_IsEnabledPropertyId => item.enabled.into(),
            UIA_ControlTypePropertyId => match id {
                Id::Text(_) => UIA_TextControlTypeId,
                Id::Chip(_) => UIA_ListItemControlTypeId,
                Id::Seek | Id::Volume | Id::Brightness => UIA_SliderControlTypeId,
                _ => UIA_ButtonControlTypeId,
            }.0.into(),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.1.is_none() { unsafe { UiaHostProviderFromHwnd(self.0) } } else { Err(Error::empty()) }
    }
}

impl IRawElementProviderFragment_Impl for Node_Impl {
    fn Navigate(&self, to: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let ids: Vec<Id> = with_app(|a| a.items.iter().map(|i| i.id).collect()).unwrap_or_default();
        let here = ids.iter().position(|i| Some(*i) == self.1);
        let next = match (to, here) {
            (NavigateDirection_Parent, _) if self.1.is_some() => return Ok(self.node(None)),
            (NavigateDirection_FirstChild, _) if self.1.is_none() => ids.first(),
            (NavigateDirection_LastChild, _) if self.1.is_none() => ids.last(),
            (NavigateDirection_NextSibling, Some(i)) => ids.get(i + 1),
            (NavigateDirection_PreviousSibling, Some(i)) if i > 0 => ids.get(i - 1),
            _ => None,
        };
        next.map(|id| self.node(Some(*id))).ok_or_else(Error::empty)
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let Some(id) = self.1 else { return Ok(std::ptr::null_mut()) }; // Windows makes one for the window
        unsafe {
            let list = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, v) in [UiaAppendRuntimeId as i32, number(id)].iter().enumerate() { SafeArrayPutElement(list, &(i as i32), v as *const _ as _)? }
            Ok(list)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if self.1.is_none() {
            return with_app(|a| { let (w, h) = a.size(); on_screen(a, rect(300.0 - w as f32 / 2.0, 0.0, w as f32, h as f32)) }).ok_or_else(gone);
        }
        let item = self.item()?;
        with_app(|a| on_screen(a, item.rect)).ok_or_else(gone)
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> { Ok(std::ptr::null_mut()) }
    fn SetFocus(&self) -> Result<()> { Ok(()) } // the notch never takes focus
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> { Ok(Node(self.0, None).into()) }
}

impl IRawElementProviderFragmentRoot_Impl for Node_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let id = with_app(|a| {
            let (x, y) = ((x - a.at.0 as f64) / a.scale, (y - a.at.1 as f64) / a.scale);
            a.items.iter().rev().find(|i| i.rect.has(x as f32, y as f32)).map(|i| i.id)
        }).flatten();
        Ok(self.node(id))
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> { Err(Error::empty()) }
}

impl IInvokeProvider_Impl for Node_Impl {
    fn Invoke(&self) -> Result<()> {
        let item = self.item()?;
        if !item.enabled { return Err(Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32))) }
        native::post(move |a| a.click(item.id));
        Ok(())
    }
}

impl IRangeValueProvider_Impl for Node_Impl {
    fn SetValue(&self, value: f64) -> Result<()> {
        let item = self.item()?;
        if !item.enabled { return Err(Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTENABLED as i32))) }
        let value = value.clamp(0.0, self.Maximum()?);
        native::post(move |a| if item.id == Id::Seek { a.seek(value) } else { a.set_value(item.id, value) });
        Ok(())
    }
    fn Value(&self) -> Result<f64> { Ok(self.item()?.value.unwrap_or_default().0) }
    fn IsReadOnly(&self) -> Result<BOOL> { Ok((!self.item()?.enabled).into()) }
    fn Maximum(&self) -> Result<f64> { Ok(self.item()?.value.unwrap_or_default().1) }
    fn Minimum(&self) -> Result<f64> { Ok(0.0) }
    fn LargeChange(&self) -> Result<f64> { Ok(self.Maximum()? / 10.0) }
    fn SmallChange(&self) -> Result<f64> { Ok(self.Maximum()? / 100.0) }
}
