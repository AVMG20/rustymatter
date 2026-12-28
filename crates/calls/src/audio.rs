//! Input and output devices. Both sides exchange 10 ms blocks of 48 kHz mono with the call.

use crate::mixer::Mixer;
use crate::resample::Resampler;
use crate::{BLOCK, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};

pub type Block = Box<[f32; BLOCK]>;

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// Stable id for the settings.
    pub id: String,
    pub name: String,
}

/// The available (microphones, speakers). Takes a moment: call it off the main thread.
pub fn devices() -> (Vec<Device>, Vec<Device>) {
    let host = cpal::default_host();
    let list = |devices: Result<Vec<cpal::Device>, cpal::Error>| {
        let mut out: Vec<Device> = Vec::new();
        for d in devices.unwrap_or_default() {
            if let (Ok(id), Ok(desc)) = (d.id(), d.description()) {
                let dev = Device { id: id.to_string(), name: desc.name().to_string() };
                if !out.contains(&dev) {
                    out.push(dev);
                }
            }
        }
        out
    };
    (list(host.input_devices().map(|d| d.collect())), list(host.output_devices().map(|d| d.collect())))
}

/// Something went wrong with a running stream; it has to be opened again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StreamLost {
    Input,
    Output,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The chosen device, or the system default when it is not set or not connected.
fn find(id: Option<&str>, input: bool) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    let chosen = id
        .and_then(|id| id.parse().ok())
        .and_then(|id| host.device_by_id(&id))
        .filter(|d| if input { d.supports_input() } else { d.supports_output() });
    let default = || if input { host.default_input_device() } else { host.default_output_device() };
    chosen.or_else(default).ok_or_else(|| {
        if input { "No microphone found.".to_string() } else { "No speakers or headphones found.".to_string() }
    })
}

fn explain(e: cpal::Error, input: bool) -> String {
    match e.kind() {
        ErrorKind::PermissionDenied if input => crate::permission::DENIED.to_string(),
        ErrorKind::DeviceBusy if input => "The microphone is in use by another app.".to_string(),
        _ if input => format!("Can't use the microphone: {e}"),
        _ => format!("Can't play audio: {e}"),
    }
}

/// Errors after which the stream is gone. The others (glitches, a rerouted default device) heal.
fn on_error(what: StreamLost, tx: mpsc::Sender<StreamLost>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| {
        log::info!("audio {what:?}: {e}");
        if matches!(e.kind(), ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated | ErrorKind::BackendError) {
            let _ = tx.send(what);
        }
    }
}

/// Calls `$f::<T>($args)` for the sample type of `$format`.
macro_rules! with_format {
    ($format:expr, $f:ident($($arg:expr),*)) => {
        match $format {
            SampleFormat::F32 => $f::<f32>($($arg),*),
            SampleFormat::F64 => $f::<f64>($($arg),*),
            SampleFormat::I8 => $f::<i8>($($arg),*),
            SampleFormat::I16 => $f::<i16>($($arg),*),
            SampleFormat::I32 => $f::<i32>($($arg),*),
            SampleFormat::U8 => $f::<u8>($($arg),*),
            SampleFormat::U16 => $f::<u16>($($arg),*),
            _ => Err(cpal::Error::from(ErrorKind::UnsupportedConfig)),
        }
    };
}

/// A running microphone. Stops when dropped.
pub struct Input {
    _stream: Stream,
}

impl Input {
    pub fn open(id: Option<&str>, tx: mpsc::SyncSender<Block>, errors: mpsc::Sender<StreamLost>) -> Result<Self, String> {
        let device = find(id, true)?;
        let config = device.default_input_config().map_err(|e| explain(e, true))?;
        let stream = with_format!(config.sample_format(), build_input(&device, config.into(), tx, errors))
            .map_err(|e| explain(e, true))?;
        stream.play().map_err(|e| explain(e, true))?;
        Ok(Self { _stream: stream })
    }
}

fn build_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    tx: mpsc::SyncSender<Block>,
    errors: mpsc::Sender<StreamLost>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let used = channels.min(2);
    let mut resampler = Resampler::new(config.sample_rate, RATE);
    let (mut mono, mut pcm) = (Vec::new(), Vec::<f32>::new());
    device.build_input_stream(
        config,
        move |data: &[T], _: &_| {
            mono.clear();
            mono.extend(
                data.chunks_exact(channels)
                    .map(|f| f[..used].iter().map(|s| f32::from_sample(*s)).sum::<f32>() / used as f32),
            );
            resampler.process(&mono, &mut pcm);
            while pcm.len() >= BLOCK {
                let mut block = Box::new([0.0; BLOCK]);
                block.copy_from_slice(&pcm[..BLOCK]);
                pcm.drain(..BLOCK);
                // Full = the call thread hangs: dropping audio is better than building up delay.
                let _ = tx.try_send(block);
            }
        },
        on_error(StreamLost::Input, errors),
        None,
    )
}

/// Speakers playing what the mixer renders. Stops when dropped.
pub struct Output {
    _stream: Stream,
}

impl Output {
    /// `played` gets a copy of every block, for the echo canceller.
    pub fn open(
        id: Option<&str>,
        mixer: Arc<Mutex<Mixer>>,
        played: Option<mpsc::SyncSender<Block>>,
        errors: mpsc::Sender<StreamLost>,
    ) -> Result<Self, String> {
        let device = find(id, false)?;
        let config = device.default_output_config().map_err(|e| explain(e, false))?;
        let stream = with_format!(config.sample_format(), build_output(&device, config.into(), mixer, played, errors))
            .map_err(|e| explain(e, false))?;
        stream.play().map_err(|e| explain(e, false))?;
        Ok(Self { _stream: stream })
    }
}

fn build_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    played: Option<mpsc::SyncSender<Block>>,
    errors: mpsc::Sender<StreamLost>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let mut resampler = Resampler::new(RATE, config.sample_rate);
    let mut pcm = Vec::<f32>::new();
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &_| {
            let frames = data.len() / channels;
            while pcm.len() < frames {
                let mut block = Box::new([0.0; BLOCK]);
                lock(&mixer).render(&mut block);
                resampler.process(&block[..], &mut pcm);
                if let Some(tx) = &played {
                    let _ = tx.try_send(block);
                }
            }
            for (frame, v) in data.chunks_exact_mut(channels).zip(pcm.drain(..frames)) {
                // Mono on the front pair; a surround device's other speakers stay silent.
                for (c, out) in frame.iter_mut().enumerate() {
                    *out = if c < 2 { T::from_sample(v) } else { T::EQUILIBRIUM };
                }
            }
        },
        on_error(StreamLost::Output, errors),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Real speakers, playing silence: `cargo test -p rustymatter-calls -- --ignored speakers`.
    #[test]
    #[ignore]
    fn speakers() {
        let (tx, rx) = mpsc::sync_channel(200);
        let (errors, lost) = mpsc::channel();
        println!("{:?}", devices());
        let _out = Output::open(None, Arc::default(), Some(tx), errors).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let blocks = rx.try_iter().count();
        assert!((90..=130).contains(&blocks), "{blocks} blocks of 10 ms in a second");
        assert!(lost.try_recv().is_err());
    }

    /// The real microphone; the terminal needs permission to use it.
    #[test]
    #[ignore]
    fn microphone() {
        let (tx, rx) = mpsc::sync_channel(200);
        let (errors, _lost) = mpsc::channel();
        let _input = Input::open(None, tx, errors).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let pcm: Vec<f32> = rx.try_iter().flat_map(|b| b.to_vec()).collect();
        assert!((80..=130).contains(&(pcm.len() / BLOCK)), "{} samples in a second", pcm.len());
        assert!(pcm.iter().any(|s| *s != 0.0), "only silence: no permission?");
    }
}
