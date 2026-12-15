#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicConsent {
    Allowed,
    Denied,
    RestrictedByPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicStatus {
    Ready {
        device_name: String,
        device_count: usize,
    },
    NoMicrophone,
    PermissionDenied,
    RestrictedByPolicy,
    DeviceBusy,
}

impl MicStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Ready {
                device_name,
                device_count,
            } => {
                if *device_count > 1 {
                    format!("Microphone ready: {device_name} ({device_count} devices found).")
                } else {
                    format!("Microphone ready: {device_name}.")
                }
            }
            Self::NoMicrophone => "No microphone was found on this PC.".into(),
            Self::PermissionDenied => {
                "Windows is blocking microphone access for desktop apps.".into()
            }
            Self::RestrictedByPolicy => {
                "Microphone access is disabled by your organization's Windows policy.".into()
            }
            Self::DeviceBusy => "Your microphone is busy or could not be opened.".into(),
        }
    }

    pub fn recovery_hint(&self) -> &'static str {
        match self {
            Self::Ready { .. } => {
                "Click Test microphone and speak normally to confirm Zipline can hear you."
            }
            Self::NoMicrophone => {
                "Plug in a microphone or connect a headset, then click Check again — or click Open Sound settings."
            }
            Self::PermissionDenied => {
                "Click Open Mic privacy and turn on 'Let desktop apps access your microphone', then click Check again."
            }
            Self::RestrictedByPolicy => {
                "Ask your PC administrator to enable microphone access, or skip for now and use typing."
            }
            Self::DeviceBusy => {
                "Close other apps using the microphone (such as Zoom, Teams, or Discord), then click Check again."
            }
        }
    }

    pub fn settings_uri(&self) -> Option<&'static str> {
        match self {
            Self::NoMicrophone | Self::DeviceBusy => Some("ms-settings:sound"),
            Self::PermissionDenied => Some("ms-settings:privacy-microphone"),
            Self::Ready { .. } | Self::RestrictedByPolicy => None,
        }
    }

    pub fn settings_button_label(&self) -> Option<&'static str> {
        match self {
            Self::NoMicrophone | Self::DeviceBusy => Some("Open Sound settings"),
            Self::PermissionDenied => Some("Open Mic privacy"),
            Self::Ready { .. } | Self::RestrictedByPolicy => None,
        }
    }
}

/// Evaluate Windows 10/11 microphone privacy settings from registry values.
pub fn evaluate_windows_mic_consent(
    policy_let_apps_access: Option<u32>,
    machine_value: Option<&str>,
    user_value: Option<&str>,
    non_packaged_value: Option<&str>,
) -> MicConsent {
    match policy_let_apps_access {
        Some(2) => return MicConsent::RestrictedByPolicy,
        Some(1) => return MicConsent::Allowed,
        _ => {}
    }
    for value in [machine_value, user_value, non_packaged_value]
        .into_iter()
        .flatten()
    {
        if value.trim().eq_ignore_ascii_case("deny") {
            return MicConsent::Denied;
        }
    }
    MicConsent::Allowed
}

/// Threshold (0..=100) above which a live microphone test counts as hearing speech.
pub const SPEECH_LEVEL_THRESHOLD: u8 = 8;

/// Convert a 16-bit signed PCM chunk into a 0..=100 UI meter level.
pub fn pcm_level_percent(samples: &[i16]) -> u8 {
    if samples.is_empty() {
        return 0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&sample| {
            let normalized = f64::from(sample) / f64::from(i16::MAX);
            normalized * normalized
        })
        .sum();
    let rms = (sum_sq / (samples.len() as f64)).sqrt();
    // Apply a gentle perceptual curve so normal conversational speech reads 25..85%.
    let scaled = (rms.sqrt() * 140.0).round().clamp(0.0, 100.0);
    scaled as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_windows_microphone_privacy_precedence() {
        assert_eq!(
            evaluate_windows_mic_consent(Some(2), Some("Allow"), Some("Allow"), Some("Allow")),
            MicConsent::RestrictedByPolicy
        );
        assert_eq!(
            evaluate_windows_mic_consent(Some(1), Some("Deny"), Some("Deny"), Some("Deny")),
            MicConsent::Allowed
        );
        assert_eq!(
            evaluate_windows_mic_consent(None, Some("Allow"), Some("Allow"), Some("Deny")),
            MicConsent::Denied
        );
        assert_eq!(
            evaluate_windows_mic_consent(None, Some("Allow"), Some("Allow"), Some("Allow")),
            MicConsent::Allowed
        );
        assert_eq!(
            evaluate_windows_mic_consent(None, None, None, None),
            MicConsent::Allowed
        );
    }

    #[test]
    fn maps_silence_and_speech_pcm_to_meter_percentages() {
        assert_eq!(pcm_level_percent(&[]), 0);
        assert_eq!(pcm_level_percent(&[0; 1600]), 0);
        let speech = [3200i16; 1600];
        let level = pcm_level_percent(&speech);
        assert!((SPEECH_LEVEL_THRESHOLD..=100).contains(&level));
        assert_eq!(pcm_level_percent(&[i16::MAX; 160]), 100);
    }

    #[test]
    fn mic_status_exposes_settings_links_for_recoverable_errors() {
        assert_eq!(
            MicStatus::PermissionDenied.settings_uri(),
            Some("ms-settings:privacy-microphone")
        );
        assert_eq!(
            MicStatus::NoMicrophone.settings_uri(),
            Some("ms-settings:sound")
        );
        assert_eq!(
            MicStatus::Ready {
                device_name: "USB Mic".into(),
                device_count: 1,
            }
            .settings_uri(),
            None
        );
    }
}
