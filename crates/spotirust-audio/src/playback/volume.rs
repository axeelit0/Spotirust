//! Convert the user-facing slider to a local amplitude, independently of the
//! current system volume. The OS already applies the master gain downstream.
use super::Output;

#[cfg(any(windows, test))]
const POWER: f32 = 1.75;

#[derive(Default)]
pub(super) struct VolumeCurve {
    #[cfg(any(windows, test))]
    floor: f32,
    #[cfg(any(windows, test))]
    last: (f32, f32),
}

impl VolumeCurve {
    #[cfg(windows)]
    pub(super) fn new(output: &Output) -> Self {
        // Read once when the output opens. No device calls on the render thread.
        Self::tapered(endpoint_range(output).unwrap_or(65.25))
    }

    #[cfg(not(windows))]
    pub(super) fn new(_: &Output) -> Self {
        Self::default()
    }

    #[cfg(any(windows, test))]
    fn tapered(range_db: f32) -> Self {
        // Interpolate between the endpoint limits in the power-curve domain.
        let floor = 10_f32.powf(-range_db / (20. * POWER));
        Self {
            floor,
            last: (0., 0.),
        }
    }

    #[inline]
    pub(super) fn gain(&mut self, position: f32) -> f32 {
        #[cfg(windows)]
        return self.taper(position);
        #[cfg(not(windows))]
        position
    }

    #[cfg(any(windows, test))]
    fn taper(&mut self, position: f32) -> f32 {
        // Only recompute when the slider moves. Keep mute exact and leave the
        // engine's optional gain above unity linear.
        if position != self.last.0 {
            let gain = if position <= 0. || position >= 1. {
                position
            } else {
                (self.floor + (1. - self.floor) * position).powf(POWER)
            };
            self.last = (position, gain);
        }
        self.last.1
    }
}

#[cfg(windows)]
fn endpoint_range(output: &Output) -> Option<f32> {
    use cpal::platform::DeviceInner;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::System::Com::CLSCTX_ALL;

    let device = match output {
        Output::Device(device, _) => device,
        #[cfg(any(test, feature = "lab"))]
        Output::Silent => return None,
    };
    #[allow(unreachable_patterns)]
    let endpoint = match device.as_inner() {
        DeviceInner::Wasapi(wasapi) => wasapi.immdevice()?,
        _ => return None,
    };
    let (mut min, mut max, mut step) = (0., 0., 0.);
    // SAFETY: CPAL has initialized COM for this device. Both interfaces stay on
    // this thread and the three output pointers refer to distinct live floats.
    unsafe {
        let volume: IAudioEndpointVolume = endpoint.Activate(CLSCTX_ALL, None).ok()?;
        volume.GetVolumeRange(&mut min, &mut max, &mut step).ok()?;
    }
    let range = max - min;
    (range.is_finite() && range > 0.).then_some(range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[ignore = "queries the default Windows output without playing sound"]
    fn reads_wasapi_range() {
        use cpal::traits::{DeviceTrait, HostTrait};
        let device = cpal::default_host().default_output_device().unwrap();
        let config = device.default_output_config().unwrap().config();
        let output = Output::Device(device, config);
        let range = endpoint_range(&output).expect("endpoint volume limits");
        let mut curve = VolumeCurve::new(&output);
        eprintln!(
            "Output range {range} dB, half-volume gain {}",
            curve.gain(0.5)
        );
        assert_eq!(curve.gain(0.5), VolumeCurve::tapered(range).taper(0.5));
    }

    #[test]
    fn matches_endpoint_attenuation() {
        let mut curve = VolumeCurve::tapered(63.5);
        // Reference scalar and dB read simultaneously from a Windows output.
        let db = 20. * curve.taper(0.76377994).log10();
        assert!((db + 4.024185).abs() < 0.001);
        assert!((curve.taper(0.5) - 0.305327).abs() < 0.0001);
        assert!((curve.taper(0.1) - 0.022298).abs() < 0.0001);
    }

    #[test]
    fn slider_is_monotonic_and_keeps_mute_and_unity() {
        for range in [48., 63.5, 65.25, 96.] {
            let mut curve = VolumeCurve::tapered(range);
            let mut previous = 0.;
            for step in 1..=100 {
                let position = step as f32 / 100.;
                let gain = curve.taper(position);
                assert!(gain > previous && gain <= 1.);
                assert_eq!(curve.taper(position), gain);
                previous = gain;
            }
            assert_eq!(previous, 1.);
            assert_eq!(curve.taper(1.5), 1.5);
            assert_eq!(curve.taper(0.), 0.);
        }
    }
}
