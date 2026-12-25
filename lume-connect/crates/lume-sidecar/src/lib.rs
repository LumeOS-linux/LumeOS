pub mod auth;
pub mod capture;
pub mod crypt;
pub mod dmabuf;
pub mod encoder;
pub mod ext_capture;
pub mod ext_shm;
pub mod hypr;
pub mod lumecomp;
pub mod pace;
pub mod presence;
pub mod protocol;
pub mod relay;
#[cfg(feature = "replay")]
pub mod replay;
pub mod server;
pub mod transport;
pub mod uinput;
pub mod usb;

pub const DEFAULT_SIDECAR_PORT: u16 = 4785;
