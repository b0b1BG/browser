//! Runtime configuration. One struct, settable from the rc file and `:set`.

use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabsPosition {
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabsShow {
    Always,
    Never,
    /// Reveal the sidebar only while switching tabs.
    Auto,
}

#[derive(Clone, Debug)]
pub struct Tabs {
    pub position: TabsPosition,
    /// Only used when `labels` is on; an icon-only sidebar is sized to fit
    /// the favicon.
    pub width: i32,
    pub show: TabsShow,
    /// Show the page title next to the favicon.
    pub labels: bool,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub tabs: Tabs,
    /// Let a page steal focus into a text box on load. Off, like Tridactyl,
    /// so `j` scrolls instead of typing into a search field.
    pub allow_autofocus: bool,
    /// Which dark-mode engine pages get. Off by default: inverting a site
    /// that is already dark looks worse than leaving it alone, so this is an
    /// opt-in (`set dark reader` after `:darkmode update`).
    pub dark: crate::dark::Engine,
    /// What pages see as `prefers-color-scheme`. Dark by default, matching the
    /// chrome: sites with their own dark theme then use it at no cost.
    pub colorscheme: crate::dark::ColorScheme,
    /// Animate `j`/`k`/`<C-d>` and friends instead of jumping.
    pub smoothscroll: bool,
    /// Steer sites away from VP9/AV1 video. Older GPUs (anything before
    /// Intel's 7th generation) cannot decode those in hardware, so YouTube
    /// falls back to the CPU; H.264 is far cheaper and hardware-decodable.
    pub h264only: bool,
    pub home: String,
    pub search: String,
    pub download_dir: PathBuf,
    /// Reopen last session's tabs at startup.
    pub restore_session: bool,
    /// Inject the cosmetic filter stylesheet into every frame. On by default,
    /// because most ads live in an iframe; `top` is cheaper on pages with many
    /// frames, at the cost of letting those ads through.
    pub adblock_all_frames: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tabs: Tabs {
                position: TabsPosition::Left,
                width: 220,
                show: TabsShow::Always,
                labels: false,
            },
            allow_autofocus: false,
            dark: crate::dark::Engine::Off,
            colorscheme: crate::dark::ColorScheme::Dark,
            smoothscroll: true,
            h264only: true,
            home: new_tab_page(),
            search: "https://www.google.com/search?q=%s".into(),
            download_dir: dirs_download(),
            restore_session: true,
            adblock_all_frames: true,
        }
    }
}

/// Option names, for `:set ` completion.
pub const OPTIONS: &[&str] = &[
    "adblock.frames",
    "allowautofocus",
    "colorscheme",
    "dark",
    "download_dir",
    "home",
    "media.h264only",
    "restore_session",
    "search",
    "smoothscroll",
    "tabs.labels",
    "tabs.position",
    "tabs.show",
    "tabs.width",
];

impl Config {
    /// Backs `:set key value`. Unknown keys are an error, not a silent no-op.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "tabs.position" => {
                self.tabs.position = match value {
                    "left" => TabsPosition::Left,
                    "right" => TabsPosition::Right,
                    _ => return Err(format!("tabs.position: expected left|right, got {value}")),
                }
            }
            "tabs.width" => {
                self.tabs.width = value
                    .parse()
                    .map_err(|_| format!("tabs.width: expected a number, got {value}"))?
            }
            "tabs.labels" => {
                self.tabs.labels = match value {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" => false,
                    _ => return Err(format!("tabs.labels: expected true|false, got {value}")),
                }
            }
            "tabs.show" => {
                self.tabs.show = match value {
                    "always" => TabsShow::Always,
                    "never" => TabsShow::Never,
                    "auto" => TabsShow::Auto,
                    _ => return Err(format!("tabs.show: expected always|never|auto, got {value}")),
                }
            }
            "allowautofocus" => {
                self.allow_autofocus = match value {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" => false,
                    _ => return Err(format!("allowautofocus: expected true|false, got {value}")),
                }
            }
            "adblock.frames" => {
                self.adblock_all_frames = match value {
                    "all" => true,
                    "top" => false,
                    _ => return Err(format!("adblock.frames: expected all|top, got {value}")),
                }
            }
            "dark" => self.dark = crate::dark::Engine::parse(value)?,
            "colorscheme" => self.colorscheme = crate::dark::ColorScheme::parse(value)?,
            "smoothscroll" => self.smoothscroll = boolean(key, value)?,
            "media.h264only" => self.h264only = boolean(key, value)?,
            "home" => self.home = value.into(),
            "search" => self.search = value.into(),
            "download_dir" => self.download_dir = PathBuf::from(value),
            "restore_session" => {
                self.restore_session = match value {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" => false,
                    _ => return Err(format!("restore_session: expected true|false, got {value}")),
                }
            }
            _ => return Err(format!("unknown option: {key}")),
        }
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<String> {
        Some(match key {
            "tabs.position" => match self.tabs.position {
                TabsPosition::Left => "left".into(),
                TabsPosition::Right => "right".into(),
            },
            "tabs.width" => self.tabs.width.to_string(),
            "tabs.labels" => self.tabs.labels.to_string(),
            "tabs.show" => match self.tabs.show {
                TabsShow::Always => "always".into(),
                TabsShow::Never => "never".into(),
                TabsShow::Auto => "auto".into(),
            },
            "adblock.frames" => if self.adblock_all_frames { "all".into() } else { "top".into() },
            "allowautofocus" => self.allow_autofocus.to_string(),
            "dark" => self.dark.name().to_string(),
            "colorscheme" => self.colorscheme.name().to_string(),
            "smoothscroll" => self.smoothscroll.to_string(),
            "media.h264only" => self.h264only.to_string(),
            "home" => self.home.clone(),
            "search" => self.search.clone(),
            "download_dir" => self.download_dir.display().to_string(),
            "restore_session" => self.restore_session.to_string(),
            _ => return None,
        })
    }
}

fn boolean(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" | "1" | "on" => Ok(true),
        "false" | "0" | "off" => Ok(false),
        _ => Err(format!("{key}: expected true|false, got {value}")),
    }
}

/// `$XDG_CONFIG_HOME/browser`, where the rc file lives.
pub fn config_dir() -> PathBuf {
    gtk::glib::user_config_dir().join(crate::APP_NAME)
}

/// `$XDG_DATA_HOME/browser`, for cookies, history and the filter cache.
pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join(crate::APP_NAME)
}

pub fn cache_dir() -> PathBuf {
    gtk::glib::user_cache_dir().join(crate::APP_NAME)
}

/// The bundled new-tab page, if it is where the source tree put it.
fn new_tab_page() -> String {
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent().map(|p| p.join("share/browser/index.html")));
    for path in [
        Some(data_dir().join("index.html")),
        installed,
        Some(PathBuf::from("/home/bobi/browser/index.html")),
    ]
    .into_iter()
    .flatten()
    {
        if path.exists() {
            return format!("file://{}", path.display());
        }
    }
    "about:blank".to_string()
}

fn dirs_download() -> PathBuf {
    gtk::glib::user_special_dir(gtk::glib::UserDirectory::Downloads)
        .unwrap_or_else(|| gtk::glib::home_dir().join("Downloads"))
}
