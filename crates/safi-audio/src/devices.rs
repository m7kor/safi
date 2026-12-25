use cpal::traits::{DeviceTrait, HostTrait};

/// Metadata describing an audio endpoint discovered by WASAPI/cpal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub is_default: bool,
}

/// Snapshot of available input (microphone) and output (monitor) devices.
#[derive(Debug, Clone, Default)]
pub struct DeviceInventory {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
}

/// Enumerate all active audio capture and playback devices.
pub fn enumerate_devices() -> DeviceInventory {
    let host = cpal::default_host();
    let default_in = host
        .default_input_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()));
    let default_out = host
        .default_output_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()));

    let mut inputs = Vec::new();
    if let Ok(devs) = host.input_devices() {
        for dev in devs {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| "Unknown Input".into());
            let (sample_rate, channels) = dev
                .default_input_config()
                .map(|c| (c.sample_rate(), c.channels()))
                .unwrap_or((48_000, 1));
            let is_default = default_in.as_deref() == Some(name.as_str());
            inputs.push(AudioDeviceInfo {
                name,
                sample_rate,
                channels,
                is_default,
            });
        }
    }

    let mut outputs = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for dev in devs {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| "Unknown Output".into());
            let (sample_rate, channels) = dev
                .default_output_config()
                .map(|c| (c.sample_rate(), c.channels()))
                .unwrap_or((48_000, 2));
            let is_default = default_out.as_deref() == Some(name.as_str());
            outputs.push(AudioDeviceInfo {
                name,
                sample_rate,
                channels,
                is_default,
            });
        }
    }

    DeviceInventory { inputs, outputs }
}
