use windows::Win32::UI::Accessibility::IUIAutomationElement;

/// UI Automation's `IsPassword` for a control, without reading its value. `None` when
/// the property cannot be read, which the password guard treats as a password field.
pub fn is_password_field(element: &IUIAutomationElement) -> Option<bool> {
    unsafe { element.CurrentIsPassword() }
        .ok()
        .map(|is_password| is_password.as_bool())
}
