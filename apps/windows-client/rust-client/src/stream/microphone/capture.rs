use super::{Failure, SAMPLE_RATE};
use std::{
    ptr, slice,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    core::Interface,
    Win32::{
        Media::Audio::{
            eCapture, eCommunications, AudioCategory_Communications, AudioClientProperties,
            Endpoints::IAudioEndpointVolume, IAudioCaptureClient, IAudioClient, IAudioClient2,
            IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY,
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            WAVEFORMATEX,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
    },
};

const MAX_PACKETS_PER_POLL: usize = 32;
const SAMPLE_BYTES: usize = size_of::<i16>();

pub(super) struct Apartment;

impl Apartment {
    pub(super) fn enter() -> Result<Self, Failure> {
        unsafe { local(CoInitializeEx(None, COINIT_MULTITHREADED).ok())? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) struct Source {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    volume: Option<IAudioEndpointVolume>,
    capacity: u32,
}

impl Source {
    pub(super) fn open() -> Result<Self, Failure> {
        let format = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 1,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * SAMPLE_BYTES as u32,
            nBlockAlign: SAMPLE_BYTES as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            let endpoints: IMMDeviceEnumerator =
                local(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL))?;
            let endpoint = local(endpoints.GetDefaultAudioEndpoint(eCapture, eCommunications))?;
            let volume = endpoint
                .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                .ok();
            require_unmuted(volume.as_ref())?;
            let client: IAudioClient = local(endpoint.Activate(CLSCTX_ALL, None))?;
            if let Ok(communications) = client.cast::<IAudioClient2>() {
                let properties = AudioClientProperties {
                    cbSize: size_of::<AudioClientProperties>() as u32,
                    eCategory: AudioCategory_Communications,
                    ..Default::default()
                };
                let _ = communications.SetClientProperties(&properties);
            }
            local(client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &format,
                None,
            ))?;
            let capacity = local(client.GetBufferSize())?;
            let capture = local(client.GetService())?;
            local(client.Start())?;
            Ok(Self {
                client,
                capture,
                volume,
                capacity,
            })
        }
    }

    pub(super) fn require_unmuted(&self) -> Result<(), Failure> {
        require_unmuted(self.volume.as_ref())
    }

    pub(super) fn read(
        &self,
        cancel: &AtomicBool,
        mut consume: impl FnMut(&[u8], usize, bool) -> Result<(), Failure>,
    ) -> Result<bool, Failure> {
        let mut read = false;
        for _ in 0..MAX_PACKETS_PER_POLL {
            if cancel.load(Ordering::Acquire)
                || unsafe { local(self.capture.GetNextPacketSize())? } == 0
            {
                break;
            }
            let mut bytes = ptr::null_mut();
            let mut sample_count = 0;
            let mut flags = 0;
            // The WASAPI pointer stays valid until ReleaseBuffer on this apartment.
            unsafe {
                local(self.capture.GetBuffer(
                    &mut bytes,
                    &mut sample_count,
                    &mut flags,
                    None,
                    None,
                ))?;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let discontinuity = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                let length = sample_count as usize * SAMPLE_BYTES;
                let consumed = if sample_count == 0 || sample_count > self.capacity {
                    Err(Failure::LocalCapture)
                } else if silent {
                    consume(&[], length, discontinuity)
                } else if bytes.is_null() {
                    Err(Failure::LocalCapture)
                } else {
                    consume(slice::from_raw_parts(bytes, length), 0, discontinuity)
                };
                let released = local(self.capture.ReleaseBuffer(sample_count));
                consumed.and(released)?;
            }
            read = true;
        }
        Ok(read)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn require_unmuted(volume: Option<&IAudioEndpointVolume>) -> Result<(), Failure> {
    if let Some(volume) = volume {
        if unsafe { local(volume.GetMute())? }.as_bool() {
            return Err(Failure::LocalCapture);
        }
    }
    Ok(())
}

fn local<T>(result: windows::core::Result<T>) -> Result<T, Failure> {
    result.map_err(|_| Failure::LocalCapture)
}
