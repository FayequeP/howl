#![cfg(windows)]

use std::{sync::mpsc, time::Duration};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::{Accessibility::*, WindowsAndMessaging::FindWindowW},
    },
    core::{Ref, Result, implement, w},
};

#[implement(IUIAutomationEventHandler)]
struct Probe(&'static str, mpsc::Sender<String>);

impl IUIAutomationEventHandler_Impl for Probe_Impl {
    fn HandleAutomationEvent(
        &self,
        sender: Ref<IUIAutomationElement>,
        event: UIA_EVENT_ID,
    ) -> Result<()> {
        let sender = sender.as_ref().unwrap();
        let name = unsafe { sender.CurrentName() };
        let cached = unsafe { sender.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) };
        let _ = self.1.send(format!(
            "{}: event={} name={name:?} cached={}",
            self.0,
            event.0,
            cached.is_ok()
        ));
        Ok(())
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

#[test]
#[ignore = "requires the low-spec benchmark fixture on an interactive Windows desktop"]
fn direct_invoke_events() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        let desktop = uia.GetRootElement()?;
        let hwnd = FindWindowW(None, w!("Zipline low-spec fixture"))?;
        let window = uia.ElementFromHandle(hwnd)?;
        let children = window.FindAll(TreeScope_Subtree, &uia.CreateTrueCondition()?)?;
        let mut button = None;
        for i in 0..children.Length()? {
            let el = children.GetElement(i)?;
            let name = el.CurrentName()?;
            if name == "Apply" && el.CurrentControlType()? == UIA_ButtonControlTypeId {
                button = Some(el);
            }
        }
        let button = button.expect("Apply button");
        let cache = uia.CreateCacheRequest()?;
        cache.AddProperty(UIA_RuntimeIdPropertyId)?;
        let (send, recv) = mpsc::channel();
        let handlers: Vec<IUIAutomationEventHandler> = ["desktop", "window", "button"]
            .map(|label| Probe(label, send.clone()).into())
            .into();
        for (el, handler) in [&desktop, &window, &button].into_iter().zip(&handlers) {
            uia.AddAutomationEventHandler(
                UIA_Invoke_InvokedEventId,
                el,
                TreeScope_Subtree,
                &cache,
                handler,
            )?;
        }
        let invoke =
            button.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?;
        invoke.Invoke()?;
        for _ in 0..3 {
            eprintln!(
                "delivery: {:?}",
                recv.recv_timeout(Duration::from_millis(500))
            );
        }
        uia.RemoveAllEventHandlers()?;
    }
    Ok(())
}
