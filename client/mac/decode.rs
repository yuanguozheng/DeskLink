use super::objc::*;
use crate::video::{Frame, Parser, Rows};
use anyhow::{ensure, Result};
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Time {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}
#[repr(C)]
struct Timing(Time, Time, Time);
#[repr(C)]
struct Callback {
    cb: extern "C" fn(Id, Id, i32, u32, Id, Time, Time),
    ctx: Id,
}
#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTDecompressionSessionCreate(
        a: Id,
        f: Id,
        spec: Id,
        attrs: Id,
        cb: *const Callback,
        out: *mut Id,
    ) -> i32;
    fn VTDecompressionSessionDecodeFrame(
        s: Id,
        b: Id,
        flags: u32,
        user: Id,
        status: *mut u32,
    ) -> i32;
    fn VTDecompressionSessionInvalidate(s: Id);
    static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: Id;
}
#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        a: Id,
        n: usize,
        p: *const *const u8,
        l: *const usize,
        s: i32,
        out: *mut Id,
    ) -> i32;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        a: Id,
        n: usize,
        p: *const *const u8,
        l: *const usize,
        s: i32,
        e: Id,
        out: *mut Id,
    ) -> i32;
    fn CMVideoFormatDescriptionCreateForImageBuffer(a: Id, img: Id, out: *mut Id) -> i32;
    fn CMBlockBufferCreateWithMemoryBlock(
        a: Id,
        p: *mut u8,
        len: usize,
        alloc: Id,
        source: Id,
        start: usize,
        count: usize,
        flags: u32,
        out: *mut Id,
    ) -> i32;
    fn CMSampleBufferCreateReady(
        a: Id,
        b: Id,
        f: Id,
        n: isize,
        nt: isize,
        t: *const Timing,
        ns: isize,
        size: *const usize,
        out: *mut Id,
    ) -> i32;
    fn CMSampleBufferCreateReadyWithImageBuffer(
        a: Id,
        img: Id,
        f: Id,
        t: *const Timing,
        out: *mut Id,
    ) -> i32;
    fn CMSampleBufferGetSampleAttachmentsArray(b: Id, create: u8) -> Id;
    static kCMSampleAttachmentKey_DisplayImmediately: Id;
}
#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferCreate(
        alloc: Id,
        width: usize,
        height: usize,
        format: u32,
        attrs: Id,
        out: *mut Id,
    ) -> i32;
    fn CVPixelBufferGetWidth(img: Id) -> usize;
    fn CVPixelBufferGetHeight(img: Id) -> usize;
    fn CVPixelBufferGetPixelFormatType(img: Id) -> u32;
    fn CVPixelBufferPoolCreate(a: Id, pa: Id, attr: Id, out: *mut Id) -> i32;
    fn CVPixelBufferPoolCreatePixelBuffer(a: Id, pool: Id, out: *mut Id) -> i32;
    fn CVBufferPropagateAttachments(a: Id, b: Id);
    fn CVMetalTextureCacheCreate(a: Id, attr: Id, d: Id, t: Id, out: *mut Id) -> i32;
    fn CVMetalTextureCacheCreateTextureFromImage(
        a: Id,
        c: Id,
        b: Id,
        t: Id,
        fmt: usize,
        w: usize,
        h: usize,
        p: usize,
        out: *mut Id,
    ) -> i32;
    fn CVMetalTextureGetTexture(t: Id) -> Id;
    static kCVMetalTextureUsage: Id;
    static kCVPixelBufferIOSurfacePropertiesKey: Id;
    static kCVPixelBufferMetalCompatibilityKey: Id;
    static kCVPixelBufferWidthKey: Id;
    static kCVPixelBufferHeightKey: Id;
    static kCVPixelBufferPixelFormatTypeKey: Id;
}
#[link(name = "Metal", kind = "framework")]
extern "C" {
    fn MTLCreateSystemDefaultDevice() -> Id;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorNull: Id;
}
fn check(rc: i32) -> Result<()> {
    ensure!(rc == 0, "CoreMedia/VT status={rc}");
    Ok(())
}
fn attrs() -> Id {
    let d = get!(class("NSMutableDictionary"), "dictionary");
    unsafe {
        set(
            d,
            kCVPixelBufferIOSurfacePropertiesKey,
            get!(class("NSDictionary"), "dictionary"),
        );
        set(d, kCVPixelBufferMetalCompatibilityKey, kCFBooleanTrue);
    }
    d
}
#[repr(C)]
struct Triple(usize, usize, usize);
#[derive(Default)]
struct Metal {
    queue: Id,
    cache: Owned,
    pool: Owned,
    pipeline: Id,
}
impl Drop for Metal {
    fn drop(&mut self) {
        say!(self.pipeline, "release");
        say!(self.queue, "release")
    }
}
impl Metal {
    fn compile(device: Id) -> Id {
        let mut err: Id = 0;
        let library = get!(
            device,
            "newLibraryWithSource:options:error:",
            ns(include_str!("restore.metal")),
            0usize,
            &mut err as *mut Id
        );
        let kernel = get!(library, "newFunctionWithName:", ns("restore420"));
        let pipeline = if kernel == 0 {
            0
        } else {
            get!(
                device,
                "newComputePipelineStateWithFunction:error:",
                kernel,
                &mut err as *mut Id
            )
        };
        say!(kernel, "release");
        say!(library, "release");
        if pipeline == 0 {
            ui_log!(
                "metal_pipeline fallback=blit {}",
                text(get!(err, "localizedDescription"))
            );
        }
        pipeline
    }

    unsafe fn restore(&mut self, img: Id, shift: Rows) -> Result<Owned> {
        let output = self.copy(img, shift);
        if output.is_err() && self.pipeline != 0 && self.pool.0 != 0 {
            // A decoder texture or a particular device may reject shader writes.
            // Retry the same decoded surface, then keep blits for this session.
            ui_log!("metal_restore fallback=blit");
            say!(self.pipeline, "release");
            self.pipeline = 0;
            return self.copy(img, shift);
        }
        output
    }

    unsafe fn copy(&mut self, img: Id, shift: Rows) -> Result<Owned> {
        let (w, h) = (CVPixelBufferGetWidth(img), CVPixelBufferGetHeight(img));
        let pixel = match CVPixelBufferGetPixelFormatType(img) {
            0x26387630 => 0x34323076,
            0x26386630 => 0x34323066,
            other => other,
        };
        ensure!(
            shift.2 <= w
                && shift.3 <= h
                && (pixel == u32::from_be_bytes(*b"420v") || pixel == u32::from_be_bytes(*b"420f")),
            "Metal pixel format {pixel:08x} {w}x{h}"
        );
        if self.pool.0 == 0 {
            let device = MTLCreateSystemDefaultDevice();
            ensure!(device != 0, "Metal unavailable");
            self.queue = get!(device, "newCommandQueue");
            if crate::session::setting("RESTORE") != "blit" {
                self.pipeline = Self::compile(device);
            }
            ui_log!(
                "metal_restore format={:08x} compute={}",
                CVPixelBufferGetPixelFormatType(img),
                self.pipeline != 0
            );
            let rc = CVMetalTextureCacheCreate(0, 0, device, 0, &mut self.cache.0);
            say!(device, "release");
            check(rc)?;
            let d = attrs();
            for (k, v) in [
                (kCVPixelBufferWidthKey, w),
                (kCVPixelBufferHeightKey, h),
                (kCVPixelBufferPixelFormatTypeKey, pixel as usize),
            ] {
                set(d, k, get!(class("NSNumber"), "numberWithUnsignedLong:", v))
            }
            check(CVPixelBufferPoolCreate(0, 0, d, &mut self.pool.0))?;
        }
        let mut dst = Owned::default();
        check(CVPixelBufferPoolCreatePixelBuffer(
            0,
            self.pool.0,
            &mut dst.0,
        ))?;
        CVBufferPropagateAttachments(img, dst.0);
        let compute = self.pipeline != 0
            && w % 2 == 0
            && h % 2 == 0
            && (!shift.5 || (w % 10 == 0 && h % 10 == 0));
        let writable = if compute {
            // MTLTextureUsageShaderWrite for both destination planes.
            let attrs = get!(class("NSMutableDictionary"), "dictionary");
            set(
                attrs,
                kCVMetalTextureUsage,
                get!(class("NSNumber"), "numberWithUnsignedLong:", 2usize),
            );
            attrs
        } else {
            0
        };
        let mut keep = Vec::with_capacity(4);
        let mut tex = [[0; 2]; 2];
        for (p, fmt) in [10usize, 30].into_iter().enumerate() {
            for (i, b) in [img, dst.0].into_iter().enumerate() {
                let mut t = Owned::default();
                check(CVMetalTextureCacheCreateTextureFromImage(
                    0,
                    self.cache.0,
                    b,
                    if i == 1 { writable } else { 0 },
                    fmt,
                    w >> p,
                    h >> p,
                    p,
                    &mut t.0,
                ))?;
                tex[p][i] = CVMetalTextureGetTexture(t.0);
                ensure!(tex[p][i] != 0, "Metal texture");
                keep.push(t);
            }
        }
        let cmd = get!(self.queue, "commandBuffer");
        if compute {
            let enc = get!(cmd, "computeCommandEncoder");
            ensure!(enc != 0, "Metal compute");
            say!(enc, "setComputePipelineState:", self.pipeline);
            for (i, texture) in [tex[0][0], tex[1][0], tex[0][1], tex[1][1]]
                .into_iter()
                .enumerate()
            {
                say!(enc, "setTexture:atIndex:", texture, i);
            }
            let Rows(l, t, r, b, s, bands) = shift;
            let params = [
                l / 2,
                t / 2,
                r / 2,
                b / 2,
                s / 2,
                if bands { w / 10 } else { 0 },
                h / 10,
            ]
            .map(|n| n as u32);
            say!(
                enc,
                "setBytes:length:atIndex:",
                params.as_ptr(),
                std::mem::size_of_val(&params),
                0usize
            );
            say!(
                enc,
                "dispatchThreads:threadsPerThreadgroup:",
                Triple(w / 2, h / 2, 1),
                Triple(32, 8, 1)
            );
            say!(enc, "endEncoding");
        } else {
            let enc = get!(cmd, "blitCommandEncoder");
            ensure!(enc != 0, "Metal encoder");
            for [x, y, width, height, to] in shift.moves(w, h) {
                for (p, plane) in tex.iter().enumerate() {
                    say!(enc,"copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:",plane[0],0usize,0usize,Triple(x>>p,y>>p,0),Triple(width>>p,height>>p,1),plane[1],0usize,0usize,Triple(x>>p,to>>p,0));
                }
            }
            say!(enc, "endEncoding");
        }
        say!(cmd, "commit");
        say!(cmd, "waitUntilCompleted");
        ensure!(get!(cmd, "status") == 4, "Metal copy");
        Ok(dst)
    }
}
#[derive(Default)]
pub struct Decoder {
    pts120: i64,
    params: [Vec<u8>; 3],
    session: Owned,
    format: Owned,
    metal: Metal,
}
impl Drop for Decoder {
    fn drop(&mut self) {
        if self.session.0 != 0 {
            unsafe { VTDecompressionSessionInvalidate(self.session.0) }
        }
    }
}
extern "C" fn decoded(_: Id, user: Id, status: i32, _: u32, img: Id, _: Time, _: Time) {
    // DecodeFrame is synchronous because asynchronous and temporal flags are both zero.
    if user != 0 && status == 0 && img != 0 {
        unsafe {
            *(user as *mut Owned) = Owned(CFRetain(img));
        }
    }
}
impl Decoder {
    // Start VT and the Metal command queue while SSH connects. These small,
    // private test surfaces never enter the display layer or parser state.
    pub(super) fn warm() {
        let _pool = Pool::new();
        let begin = std::time::Instant::now();
        let format = Parser {
            hevc: false,
            params: [
                vec![],
                vec![
                    0x67, 0x42, 0xc0, 0x34, 0xda, 2, 0x80, 0xbf, 0xe5, 0xc0, 0x44, 0, 0, 3, 0, 4,
                    0, 0, 3, 1, 0xe2, 0x3c, 0x60, 0xca, 0x80,
                ],
                vec![0x68, 0xce, 0x0f, 0xc8],
            ],
        };
        unsafe {
            let vt = Self::default().open(&format).is_ok();
            let mut img = Owned::default();
            let metal = CVPixelBufferCreate(
                0,
                100,
                100,
                u32::from_be_bytes(*b"420v"),
                attrs(),
                &mut img.0,
            ) == 0
                && img.0 != 0
                && Metal::default()
                    .restore(img.0, Rows(0, 0, 100, 100, 0, true))
                    .is_ok();
            ui_log!(
                "render_warm vt={vt} metal={metal} elapsed_ms={:.2}",
                begin.elapsed().as_secs_f64() * 1000.
            );
        }
    }
    unsafe fn open(&mut self, p: &Parser) -> Result<()> {
        let pts = self.pts120;
        *self = Self::default();
        self.pts120 = pts;
        let v = &p.params[if p.hevc { 0 } else { 1 }..];
        let ptr: Vec<_> = v.iter().map(|e| e.as_ptr()).collect();
        let sizes: Vec<_> = v.iter().map(|e| e.len()).collect();
        check(if p.hevc {
            CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                0,
                3,
                ptr.as_ptr(),
                sizes.as_ptr(),
                4,
                0,
                &mut self.format.0,
            )
        } else {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                0,
                2,
                ptr.as_ptr(),
                sizes.as_ptr(),
                4,
                &mut self.format.0,
            )
        })?;
        let spec = get!(class("NSMutableDictionary"), "dictionary");
        set(
            spec,
            kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
            kCFBooleanTrue,
        );
        let cb = Callback {
            cb: decoded,
            ctx: 0,
        };
        check(VTDecompressionSessionCreate(
            0,
            self.format.0,
            spec,
            attrs(),
            &cb,
            &mut self.session.0,
        ))?;
        self.params = p.params.clone();

        Ok(())
    }
    pub fn decode(
        &mut self,
        p: &Parser,
        data: &[u8],
        rows: Option<Rows>,
        f: &Frame,
    ) -> Result<(Owned, std::time::Instant)> {
        unsafe {
            if self.params != p.params || self.session.0 == 0 {
                self.open(p)?
            }
            let mut block = Owned::default();
            let mut sample = Owned::default();
            let n = data.len();
            check(CMBlockBufferCreateWithMemoryBlock(
                0,
                data.as_ptr() as *mut u8,
                n,
                kCFAllocatorNull,
                0,
                0,
                n,
                0,
                &mut block.0,
            ))?;
            // Changing time scales on an absolute frame ID would make PTS
            // jump backwards when moving the window onto a ProMotion screen.
            self.pts120 += 120 / i64::from(f.m.fps());
            let timing = Timing(
                Time {
                    value: 1,
                    scale: f.m.fps(),
                    flags: 1,
                    epoch: 0,
                },
                Time {
                    value: self.pts120,
                    scale: 120,
                    flags: 1,
                    epoch: 0,
                },
                Time::default(),
            );
            check(CMSampleBufferCreateReady(
                0,
                block.0,
                self.format.0,
                1,
                1,
                &timing,
                1,
                &n,
                &mut sample.0,
            ))?;
            let mut img = Owned::default();
            let mut flags = 0;
            check(VTDecompressionSessionDecodeFrame(
                self.session.0,
                sample.0,
                0,
                (&mut img as *mut Owned) as usize,
                &mut flags,
            ))?;
            ensure!(img.0 != 0, "no VT frame ({flags})");
            let vt_done = std::time::Instant::now();
            if let Some(r) = rows {
                ensure!(
                    CVPixelBufferGetWidth(img.0) == f.m.w as usize
                        && CVPixelBufferGetHeight(img.0) == f.m.h as usize,
                    "VT dimensions differ from scroll geometry"
                );
                img = self.metal.restore(img.0, r)?
            }
            let mut fmt = Owned::default();
            let mut out = Owned::default();
            check(CMVideoFormatDescriptionCreateForImageBuffer(
                0, img.0, &mut fmt.0,
            ))?;
            check(CMSampleBufferCreateReadyWithImageBuffer(
                0, img.0, fmt.0, &timing, &mut out.0,
            ))?;
            let a = CMSampleBufferGetSampleAttachmentsArray(out.0, 1);
            set(
                get!(a, "objectAtIndex:", 0usize),
                kCMSampleAttachmentKey_DisplayImmediately,
                kCFBooleanTrue,
            );
            Ok((out, vt_done))
        }
    }
}
pub fn probe_frame(
    dec: &mut Decoder,
    p: &Parser,
    b: &[u8],
    r: Option<Rows>,
    f: &Frame,
) -> Result<()> {
    let _pool = Pool::new();
    dec.decode(p, b, r, f)?;
    Ok(())
}
