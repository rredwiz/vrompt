//! Pictures and sound into the mp4, through the encoders Windows offers: the graphics card's own (NVIDIA, AMD, Intel), else
//! Microsoft's on the processor.
use crate::mp4::{Codec, VIDEO, Writer};
use crate::settings::log;
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, Result};

pub type File = Arc<Mutex<Option<Writer>>>;

fn pair(a: u32, b: u32) -> u64 { (a as u64) << 32 | b as u64 }

unsafe fn picture_type(sub: &GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, 2)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, 1)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, 2)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, 5)?;
        Ok(t)
    }
}

struct Waiting { room: u32, queue: VecDeque<IMFSample> }
// Samples may be handed from thread to thread.
unsafe impl Send for Waiting {}

pub struct Pictures {
    mft: IMFTransform,
    api: Option<ICodecAPI>,
    allocator: IMFVideoSampleAllocatorEx,
    waiting: Arc<Mutex<Waiting>>,
    thread: Option<std::thread::JoinHandle<()>>,
    file: File,
    /// The processor's encoder wants the picture in ordinary memory.
    slow: Option<(ID3D11DeviceContext, ID3D11Texture2D, u32, u32)>,
    frame_dur: i64,
    pub name: String,
    pub codec: Codec,
}
// Every call to the encoder is made by the picture thread, or by the thread below that only fetches.
unsafe impl Send for Pictures {}
struct Moved<T>(T);
unsafe impl<T> Send for Moved<T> {}
impl<T> Moved<T> { fn take(self) -> T { self.0 } }

pub struct Wish { pub w: u32, pub h: u32, pub fps: u32, pub codec: Codec, pub hardware: bool }

impl Pictures {
    pub fn open(device: &ID3D11Device, ctx: &ID3D11DeviceContext, file: File, wish: &Wish) -> Result<Pictures> {
        unsafe {
            let &Wish { w, h, fps, codec, hardware } = wish;
            let out = if codec == Codec::Hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 };
            let kind = |s| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: s };
            let (mut list, mut n) = (std::ptr::null_mut(), 0);
            let flags = if hardware { MFT_ENUM_FLAG_HARDWARE } else { MFT_ENUM_FLAG_SYNCMFT } | MFT_ENUM_FLAG_SORTANDFILTER;
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&kind(MFVideoFormat_NV12)), Some(&kind(out)), &mut list, &mut n)?;
            let all: Vec<IMFActivate> = (0..n as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list.cast()));
            let (mut token, mut manager) = (0, None::<IMFDXGIDeviceManager>);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(device, token)?;

            let mut why = windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND);
            for a in all {
                // With two graphics cards only the encoder of the card that has the screen can take its pictures.
                match Self::with(&a, &manager, out, wish) {
                    Ok((mft, api)) => {
                        let (mut name, mut len) = (windows::core::PWSTR::null(), 0);
                        let _ = a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len);
                        let text = if name.is_null() { String::new() } else { name.to_string().unwrap_or_default() };
                        CoTaskMemFree(Some(name.0.cast()));
                        let mut allocator: Option<IMFVideoSampleAllocatorEx> = None;
                        MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut allocator as *mut Option<IMFVideoSampleAllocatorEx> as _)?;
                        let allocator = allocator.unwrap();
                        allocator.SetDirectXManager(&manager)?;
                        let mut at: Option<IMFAttributes> = None;
                        MFCreateAttributes(&mut at, 2)?;
                        let at = at.unwrap();
                        at.SetUINT32(&MF_SA_D3D11_BINDFLAGS, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32)?;
                        allocator.InitializeSampleAllocatorEx(4, 24, &at, &picture_type(&MFVideoFormat_NV12, w, h, fps)?)?;
                        let slow = if hardware { None } else {
                            let d = D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12, SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default() };
                            let mut t = None;
                            device.CreateTexture2D(&d, None, Some(&mut t))?;
                            Some((ctx.clone(), t.unwrap(), w, h))
                        };
                        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
                        let mut p = Pictures { mft, api, allocator, waiting: Arc::new(Mutex::new(Waiting { room: 0, queue: VecDeque::new() })), thread: None, file, slow, frame_dur: (10_000_000 + fps as i64 / 2) / fps as i64, name: text, codec };
                        if hardware { p.listen()? }
                        return Ok(p);
                    }
                    Err(e) => { let _ = a.ShutdownObject(); why = e }
                }
            }
            Err(why)
        }
    }

    unsafe fn with(a: &IMFActivate, manager: &IMFDXGIDeviceManager, out: GUID, wish: &Wish) -> Result<(IMFTransform, Option<ICodecAPI>)> {
        unsafe {
            let &Wish { w, h, fps, hardware, codec } = wish;
            let mft: IMFTransform = a.ActivateObject()?;
            if hardware {
                mft.GetAttributes()?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            }
            let api = mft.cast::<ICodecAPI>().ok();
            let set = |k: &GUID, v: VARIANT| api.as_ref().is_some_and(|a| a.SetValue(k, &v).is_ok());
            // The same sharpness all the time, as many bytes as that takes. Nearly nothing for a quiet screen; the ceiling is for games.
            let quality = std::env::var("VROMPT_QUALITY").ok().and_then(|q| q.parse().ok()).unwrap_or(if codec == Codec::Hevc { 48u32 } else { 55 });
            let even = set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_Quality.0 as u32)) && set(&CODECAPI_AVEncCommonQuality, VARIANT::from(quality));
            set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 60));
            let t = picture_type(&out, w, h, fps)?;
            t.SetUINT32(&MF_MT_AVG_BITRATE, 2_500_000)?;
            t.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps * 60)?; // full pictures come by time, see `add`
            t.SetUINT32(&MF_MT_MPEG2_PROFILE, if codec == Codec::Hevc { 1 } else { 100 })?;
            mft.SetOutputType(0, &t, 0)?;
            mft.SetInputType(0, &picture_type(&MFVideoFormat_NV12, w, h, fps)?, 0)?;
            if !even { log("encoder: no even quality, a fixed rate instead") }
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            if !set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 60)) { log("encoder: keeps its own distance between full pictures") }
            set(&CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(70u32));
            Ok((mft, api))
        }
    }

    /// Fetches what the graphics card has finished.
    fn listen(&mut self) -> Result<()> {
        let events: IMFMediaEventGenerator = self.mft.cast()?;
        let m = Moved((events, self.mft.clone()));
        let (waiting, file) = (self.waiting.clone(), self.file.clone());
        self.thread = Some(std::thread::spawn(move || unsafe {
            let (events, mft) = m.take();
            while let Ok(e) = events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) {
                match MF_EVENT_TYPE(e.GetType().unwrap_or(0) as i32) {
                    METransformNeedInput => {
                        let mut w = waiting.lock().unwrap();
                        match w.queue.pop_front() {
                            Some(s) => { let _ = mft.ProcessInput(0, &s, 0); }
                            None => w.room += 1,
                        }
                    }
                    METransformHaveOutput => { if let Err(e) = fetch(&mft, &file, None) { log(&format!("encoder: {e}")) } }
                    METransformDrainComplete => break,
                    _ => {}
                }
            }
        }));
        Ok(())
    }

    /// An empty picture to draw on, or none if the encoder is that far behind.
    pub fn blank(&self) -> Option<(IMFSample, ID3D11Texture2D, u32)> {
        unsafe {
            let s = self.allocator.AllocateSample().ok()?;
            let b: IMFDXGIBuffer = s.GetBufferByIndex(0).ok()?.cast().ok()?;
            let mut t = None;
            b.GetResource(&ID3D11Texture2D::IID, &mut t as *mut Option<ID3D11Texture2D> as _).ok()?;
            Some((s, t?, b.GetSubresourceIndex().ok()?))
        }
    }

    /// `at` in 100 ns.
    pub fn add(&self, s: IMFSample, at: i64, full: bool) -> Result<()> {
        unsafe {
            s.SetSampleTime(at)?;
            s.SetSampleDuration(self.frame_dur)?;
            if let (true, Some(api)) = (full, &self.api) {
                let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            if let Some((ctx, still, w, h)) = &self.slow {
                let s = self.in_memory(&s, ctx, still, *w as usize, *h as usize, at)?;
                self.mft.ProcessInput(0, &s, 0)?;
                return fetch(&self.mft, &self.file, Some(()));
            }
            let mut q = self.waiting.lock().unwrap();
            if q.room > 0 && q.queue.is_empty() {
                q.room -= 1;
                self.mft.ProcessInput(0, &s, 0)?;
            } else {
                q.queue.push_back(s);
            }
            Ok(())
        }
    }

    unsafe fn in_memory(&self, s: &IMFSample, ctx: &ID3D11DeviceContext, still: &ID3D11Texture2D, w: usize, h: usize, at: i64) -> Result<IMFSample> {
        unsafe {
            let b: IMFDXGIBuffer = s.GetBufferByIndex(0)?.cast()?;
            let mut t: Option<ID3D11Texture2D> = None;
            b.GetResource(&ID3D11Texture2D::IID, &mut t as *mut _ as _)?;
            ctx.CopySubresourceRegion(still, 0, 0, 0, 0, t.as_ref().unwrap(), b.GetSubresourceIndex()?, None);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(still, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let out = MFCreateMemoryBuffer((w * h * 3 / 2) as u32)?;
            let mut p = std::ptr::null_mut();
            out.Lock(&mut p, None, None)?;
            for y in 0..h * 3 / 2 { std::ptr::copy_nonoverlapping((m.pData as *const u8).add(y * m.RowPitch as usize), p.add(y * w), w) }
            out.Unlock()?;
            out.SetCurrentLength((w * h * 3 / 2) as u32)?;
            ctx.Unmap(still, 0);
            let n = MFCreateSample()?;
            n.AddBuffer(&out)?;
            n.SetSampleTime(at)?;
            n.SetSampleDuration(self.frame_dur)?;
            Ok(n)
        }
    }

    /// Waits until everything is in the file.
    pub fn finish(mut self) {
        unsafe {
            for _ in 0..300 {
                if self.waiting.lock().unwrap().queue.is_empty() { break }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            match self.thread.take() {
                Some(t) => {
                    for _ in 0..400 { if t.is_finished() { return } std::thread::sleep(std::time::Duration::from_millis(5)) }
                    log("encoder: did not finish");
                }
                None => { let _ = fetch(&self.mft, &self.file, Some(())); }
            }
        }
    }
}

/// One finished picture, or (`all`) as many as there are.
unsafe fn fetch(mft: &IMFTransform, file: &File, all: Option<()>) -> Result<()> {
    unsafe {
        loop {
            let info = mft.GetOutputStreamInfo(0)?;
            let own = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            let sample = if own { None } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 21))?)?;
                Some(s)
            };
            let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(sample), ..Default::default() }];
            let r = mft.ProcessOutput(0, &mut o, &mut 0);
            let s = ManuallyDrop::take(&mut o[0].pSample);
            ManuallyDrop::drop(&mut o[0].pEvents);
            match r {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => { mft.SetOutputType(0, &mft.GetOutputAvailableType(0, 0)?, 0)?; if all.is_none() { return Ok(()) } continue }
                r => r?,
            }
            if let Some(s) = s {
                let at = ((s.GetSampleTime()? * VIDEO as i64 + 5_000_000) / 10_000_000) as u64;
                with_bytes(&s, |b| if let Some(f) = &mut *file.lock().unwrap() {
                    if let Err(e) = f.picture(at, b) { log(&format!("file: {e}")) }
                })?;
            }
            if all.is_none() { return Ok(()) }
        }
    }
}

unsafe fn with_bytes(s: &IMFSample, f: impl FnOnce(&[u8])) -> Result<()> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut n))?;
        f(std::slice::from_raw_parts(p, n as usize));
        b.Unlock()
    }
}

/// Sound: 48 kHz stereo to AAC, 96 kbit a second.
pub struct Sounds { mft: IMFTransform, file: File, at: i64 }
unsafe impl Send for Sounds {}

impl Sounds {
    pub fn open(file: File) -> Result<Sounds> {
        const AAC: GUID = GUID::from_u128(0x93AF0C51_2275_45D2_A35B_F2BA21CAED00);
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&AAC, None, CLSCTX_ALL)?;
            let kind = |sub: &GUID, align: u32, bytes: u32| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
                if align > 0 { t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, align)? }
                Ok(t)
            };
            mft.SetOutputType(0, &kind(&MFAudioFormat_AAC, 0, 12000)?, 0)?;
            mft.SetInputType(0, &kind(&MFAudioFormat_PCM, 4, 192_000)?, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Sounds { mft, file, at: 0 })
        }
    }

    pub fn add(&mut self, sound: &[[f32; 2]]) -> Result<()> {
        unsafe {
            let n = sound.len() * 4;
            let b = MFCreateMemoryBuffer(n as u32)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            for (i, s) in sound.iter().enumerate() { (p as *mut [i16; 2]).add(i).write_unaligned([crate::sound::soft16(s[0]), crate::sound::soft16(s[1])]) }
            b.Unlock()?;
            b.SetCurrentLength(n as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(self.at * 10_000 / 48)?;
            s.SetSampleDuration(sound.len() as i64 * 10_000 / 48)?;
            self.at += sound.len() as i64;
            self.mft.ProcessInput(0, &s, 0)?;
            self.fetch()
        }
    }

    unsafe fn fetch(&self) -> Result<()> {
        unsafe {
            loop {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(4096)?)?;
                let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(Some(s)), ..Default::default() }];
                let r = self.mft.ProcessOutput(0, &mut o, &mut 0);
                let s = ManuallyDrop::take(&mut o[0].pSample);
                ManuallyDrop::drop(&mut o[0].pEvents);
                match r {
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    r => r?,
                }
                if let Some(s) = s { with_bytes(&s, |b| if let Some(f) = &mut *self.file.lock().unwrap() { f.sound(b) })? }
            }
        }
    }

    pub fn finish(self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            let _ = self.fetch();
        }
    }
}
