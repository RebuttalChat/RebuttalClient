use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::{self, BufRead},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
};

#[derive(Debug, Clone)]
pub struct CachedAvatar {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct OverlayPeer {
    #[serde(default)]
    pub peer_id: String,
    pub name: String,
    #[serde(default)]
    pub avatar_key: Option<String>,
    #[serde(default)]
    pub talking: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub deafened: bool,
    #[serde(default)]
    pub watching_me: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverlayPosition {
    TopLeft,
    MidLeft,
    BottomLeft,
    TopRight,
    MidRight,
    BottomRight,
}

impl Default for OverlayPosition {
    fn default() -> Self {
        Self::TopLeft
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub position: OverlayPosition,
    pub font_size: f32,
    pub avatar_size: f32,
    pub max_videos: usize,
    pub show_own_video: bool,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            position: OverlayPosition::TopLeft,
            font_size: 14.0,
            avatar_size: 28.0,
            max_videos: 2,
            show_own_video: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CachedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OverlayTheme {
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_bg_rgba")]
    pub bg_rgba: [u8; 4],
    #[serde(default = "default_text_rgba")]
    pub text_rgba: [u8; 4],
    #[serde(default = "default_talking_rgba")]
    pub talking_rgba: [u8; 4],
    #[serde(default = "default_rounded")]
    pub rounded: bool,
}

fn default_bg_rgba() -> [u8; 4] {
    [18, 20, 26, 225]
}

fn default_text_rgba() -> [u8; 4] {
    [255, 255, 255, 255]
}

fn default_talking_rgba() -> [u8; 4] {
    [80, 220, 120, 255]
}

fn default_rounded() -> bool {
    true
}

impl Default for OverlayTheme {
    fn default() -> Self {
        Self {
            font_family: None,
            bg_rgba: default_bg_rgba(),
            text_rgba: default_text_rgba(),
            talking_rgba: default_talking_rgba(),
            rounded: default_rounded(),
        }
    }
}
#[derive(Debug, Clone, Default)]
pub struct OverlayState {
    pub peers: Vec<OverlayPeer>,
    pub theme: OverlayTheme,
    pub config: OverlayConfig,
    pub avatars: HashMap<String, CachedAvatar>,
    pub video_frames: HashMap<String, CachedVideoFrame>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum IncomingMsg {
    State {
        #[serde(default)]
        in_voice: bool,
        #[serde(default)]
        peers: Vec<OverlayPeer>,
    },
    Theme {
        #[serde(default)]
        font_family: Option<String>,
        #[serde(default = "default_bg_rgba")]
        bg_rgba: [u8; 4],
        #[serde(default = "default_text_rgba")]
        text_rgba: [u8; 4],
        #[serde(default = "default_talking_rgba")]
        talking_rgba: [u8; 4],
        #[serde(default = "default_rounded")]
        rounded: bool,
    },
    Config {
        #[serde(flatten)]
        config: OverlayConfig,
    },
    Avatar {
        avatar_key: String,
        width: u32,
        height: u32,
        rgba_base64: String,
    },
    VideoFrame {
        peer_id: String,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
        #[serde(default)]
        rgba_base64: Option<String>,
    },
    VideoShm {
        peer_id: String,
        #[serde(default)]
        shm_path: Option<String>,
        #[serde(default)]
        slot: usize,
        #[serde(default)]
        active: bool,
    },
}

const SHM_SLOT_BYTES: u64 = 65536;
const MAX_SHM_SLOTS: usize = 24;

fn read_shm_slot(shm_path: &str, slot: usize) -> Option<CachedVideoFrame> {
    if slot >= MAX_SHM_SLOTS {
        return None;
    }
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::open(shm_path).ok()?;
    let base = (slot as u64) * SHM_SLOT_BYTES;
    let mut header = [0u8; 16];
    file.read_exact_at(&mut header, base).ok()?;
    let width = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let height = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if byte_len == 0 || (byte_len as u64) + 16 > SHM_SLOT_BYTES {
        return None;
    }
    let mut rgba = vec![0u8; byte_len];
    file.read_exact_at(&mut rgba, base + 16).ok()?;
    Some(CachedVideoFrame {
        width,
        height,
        rgba,
    })
}

pub fn spawn_stdin_reader<F>(
    state: Arc<Mutex<OverlayState>>,
    should_exit: Arc<AtomicBool>,
    on_update: F,
) where
    F: Fn() + Send + 'static,
{
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(text) if !text.trim().is_empty() => {
                    if let Ok(msg) = serde_json::from_str::<IncomingMsg>(&text) {
                        let mut guard = state.lock().unwrap();
                        match msg {
                            IncomingMsg::State { in_voice, peers } => {
                                if in_voice {
                                    guard.peers = peers;
                                    let active_ids: std::collections::HashSet<String> =
                                        guard.peers.iter().map(|p| p.peer_id.clone()).collect();
                                    guard.video_frames.retain(|id, _| active_ids.contains(id));
                                } else {
                                    guard.peers.clear();
                                    guard.video_frames.clear();
                                }
                            }

                            IncomingMsg::Theme {
                                font_family,
                                bg_rgba,
                                text_rgba,
                                talking_rgba,
                                rounded,
                            } => {
                                guard.theme = OverlayTheme {
                                    font_family,
                                    bg_rgba,
                                    text_rgba,
                                    talking_rgba,
                                    rounded,
                                };
                            }
                            IncomingMsg::Config { config } => {
                                guard.config = config;
                            }
                            IncomingMsg::Avatar {
                                avatar_key,
                                width,
                                height,
                                rgba_base64,
                            } => {
                                if let Ok(rgba) = BASE64.decode(rgba_base64) {
                                    if rgba.len() == (width as usize) * (height as usize) * 4 {
                                        guard.avatars.insert(
                                            avatar_key,
                                            CachedAvatar {
                                                width,
                                                height,
                                                rgba,
                                            },
                                        );
                                    }
                                }
                            }
                            IncomingMsg::VideoFrame {
                                peer_id,
                                active,
                                width,
                                height,
                                rgba_base64,
                            } => {
                                if !active {
                                    guard.video_frames.remove(&peer_id);
                                } else if let Some(b64) = rgba_base64 {
                                    if let Ok(rgba) = BASE64.decode(b64) {
                                        if rgba.len() == (width as usize) * (height as usize) * 4 {
                                            guard.video_frames.insert(
                                                peer_id,
                                                CachedVideoFrame {
                                                    width,
                                                    height,
                                                    rgba,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            IncomingMsg::VideoShm {
                                peer_id,
                                shm_path,
                                slot,
                                active,
                            } => {
                                if !active {
                                    guard.video_frames.remove(&peer_id);
                                } else if let Some(path) = shm_path {
                                    if let Some(frame) = read_shm_slot(&path, slot) {
                                        guard.video_frames.insert(peer_id, frame);
                                    }
                                }
                            }
                        }
                        drop(guard);
                        on_update();
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        should_exit.store(true, Ordering::SeqCst);
        on_update();
    });
}
