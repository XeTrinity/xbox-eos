//! What the kernel answers.

/// Results of calls, as Windows NT numbers them.
pub mod status {
    pub const SUCCESS: u32 = 0;
    pub const USER_APC: u32 = 0xC0;
    pub const TIMEOUT: u32 = 0x102;
    pub const PENDING: u32 = 0x103;
    pub const OBJECT_NAME_EXISTS: u32 = 0x4000_0000;
    pub const NO_MORE_FILES: u32 = 0x8000_0006;
    pub const NO_MORE_ENTRIES: u32 = 0x8000_001A;
    pub const UNSUCCESSFUL: u32 = 0xC000_0001;
    pub const NOT_IMPLEMENTED: u32 = 0xC000_0002;
    pub const INVALID_HANDLE: u32 = 0xC000_0008;
    pub const INVALID_PARAMETER: u32 = 0xC000_000D;
    pub const NO_SUCH_DEVICE: u32 = 0xC000_000E;
    pub const NO_SUCH_FILE: u32 = 0xC000_000F;
    pub const INVALID_DEVICE_REQUEST: u32 = 0xC000_0010;
    pub const END_OF_FILE: u32 = 0xC000_0011;
    pub const WRONG_VOLUME: u32 = 0xC000_0012;
    pub const NO_MEDIA: u32 = 0xC000_0013;
    pub const UNRECOGNIZED_MEDIA: u32 = 0xC000_0014;
    pub const NO_MEMORY: u32 = 0xC000_0017;
    pub const CONFLICTING_ADDRESSES: u32 = 0xC000_0018;
    pub const ACCESS_DENIED: u32 = 0xC000_0022;
    pub const BUFFER_TOO_SMALL: u32 = 0xC000_0023;
    pub const OBJECT_TYPE_MISMATCH: u32 = 0xC000_0024;
    pub const DISK_CORRUPT: u32 = 0xC000_0032;
    pub const OBJECT_NAME_INVALID: u32 = 0xC000_0033;
    pub const OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
    pub const OBJECT_NAME_COLLISION: u32 = 0xC000_0035;
    pub const OBJECT_PATH_NOT_FOUND: u32 = 0xC000_003A;
    pub const SHARING_VIOLATION: u32 = 0xC000_0043;
    pub const MUTANT_NOT_OWNED: u32 = 0xC000_0046;
    pub const SEMAPHORE_LIMIT_EXCEEDED: u32 = 0xC000_0047;
    pub const DELETE_PENDING: u32 = 0xC000_0056;
    pub const INVALID_IMAGE_FORMAT: u32 = 0xC000_007B;
    pub const DISK_FULL: u32 = 0xC000_007F;
    pub const DEVICE_DATA_ERROR: u32 = 0xC000_009C;
    pub const DEVICE_NOT_CONNECTED: u32 = 0xC000_009D;
    pub const NOT_AT_BASE: u32 = 0xC000_009F;
    pub const WRITE_PROTECTED: u32 = 0xC000_00A2;
    pub const DEVICE_NOT_READY: u32 = 0xC000_00A3;
    pub const FILE_IS_A_DIRECTORY: u32 = 0xC000_00BA;
    pub const NOT_SAME_DEVICE: u32 = 0xC000_00D4;
    pub const DIRECTORY_NOT_EMPTY: u32 = 0xC000_0101;
    pub const NOT_A_DIRECTORY: u32 = 0xC000_0103;
    pub const CANNOT_DELETE: u32 = 0xC000_0121;
    pub const DLL_NOT_FOUND: u32 = 0xC000_0135;
    pub const ORDINAL_NOT_FOUND: u32 = 0xC000_0138;
    pub const ENTRYPOINT_NOT_FOUND: u32 = 0xC000_0139;
    pub const UNRECOGNIZED_VOLUME: u32 = 0xC000_014F;
    /// The disc drive has not found out yet what kind of disc is in it. Windows
    /// NT uses the number for something else.
    pub const NOT_CHECKED: u32 = 0xC000_0156;
    pub const NOT_FOUND: u32 = 0xC000_0225;
    pub const NOT_MOUNTED: u32 = 0xC000_026E;
    pub const DEVICE_REMOVED: u32 = 0xC000_02B6;
    /// Not from Windows NT: there is no key pressed since the last time.
    pub const NO_INPUT: u32 = 0x48F;
}
