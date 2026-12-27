// What gpui-pre-media's build script makes from the macOS SDK with bindgen, by
// hand and only as far as that crate uses it (stub.rs). For a check: nothing
// here is linked or run. A new version of the crate that uses more fails to
// compile until its names are added.

pub type CMItemIndex = isize;
pub type CMVideoCodecType = u32;
pub type CVReturn = i32;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct CMSampleTimingInfo {
    pub duration: CMTime,
    pub presentationTimeStamp: CMTime,
    pub decodeTimeStamp: CMTime,
}

unsafe extern "C" {
    pub fn CMTimeMake(value: i64, timescale: i32) -> CMTime;
    pub static kCMTimeInvalid: CMTime;
    pub static kCMSampleAttachmentKey_NotSync: core_foundation::string::CFStringRef;
}

pub const kCVReturnSuccess: i32 = 0;
pub const kCMVideoCodecType_H264: u32 = u32::from_be_bytes(*b"avc1");
pub const kCVPixelFormatType_32BGRA: u32 = u32::from_be_bytes(*b"BGRA");
pub const kCVPixelFormatType_420YpCbCr8BiPlanarFullRange: u32 = u32::from_be_bytes(*b"420f");
pub const kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange: u32 = u32::from_be_bytes(*b"420v");
pub const kCVPixelFormatType_420YpCbCr8Planar: u32 = u32::from_be_bytes(*b"y420");
