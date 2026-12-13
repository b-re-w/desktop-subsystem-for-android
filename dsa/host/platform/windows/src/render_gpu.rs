//! Which GPU the host renderer runs on.
//!
//! By default the renderer runs on the GPU that drives the primary monitor, so a frame never
//! crosses from one GPU to another on its way to the screen and a laptop's discrete GPU stays
//! asleep. The renderer uses one GPU, so a task window on a monitor that another GPU drives
//! is still rendered by the primary monitor's GPU, and Windows moves its frames across.
//!
//! The user chooses another GPU in the settings app, which keeps the choice in the service's
//! settings; the window manager asks the service for it when it starts. Before the settings
//! app, the choice was made in `%LOCALAPPDATA%\DSA\compositor.json`, and that file still
//! counts: the service starts a user who has never saved settings from it, and the window
//! manager reads it when it cannot reach the service.
//!
//! ```json
//! { "render_gpu": "discrete" }
//! ```
//!
//! `render_gpu` is `display` (the default), `integrated`, `discrete`, or part of a GPU's name
//! (`"RTX"`, `"Arc"`), matched ignoring case. The renderer chooses when it starts, so a new
//! value takes effect when `dsa-wm` starts again. When no GPU matches, the renderer
//! ranks the GPUs itself (a discrete GPU first) and the window manager's log says so.
//!
//! The choice itself ([`choose`], and the log lines that say what was asked for and what the
//! renderer got) is the shared device layer's, re-exported here. What is left here is
//! `compositor.json`, plain data tested on every platform; the Windows calls that
//! find the displays and name the adapters are in `dsx_hal::render_gpu::host`
//! (`compositor::display_gpu`).

use std::path::{Path, PathBuf};

use serde::Deserialize;

pub use dsa_host_core::render_gpu::RenderGpu;
pub use dsx_hal::render_gpu::request::{
    choose, describe_outcome, describe_request, AdapterName, DisplaySource, GpuRequest, Luid,
    RendererGpu,
};

/// The render GPU a user chose in their `compositor.json`, below their local application
/// data folder, before the settings app kept it. `None` when the file is missing or unusable.
pub fn previous_render_gpu(local_app_data: &Path) -> Option<String> {
    let path = default_settings_file(Some(local_app_data));
    #[cfg(windows)]
    {
        let root = crate::paths::UserRoot::in_local_app_data(local_app_data);
        if std::fs::symlink_metadata(root.dir()).is_ok() {
            crate::safe_fs::guard_files(root.dir(), &[&path]).ok()?;
        }
    }
    if !path.exists() {
        return None;
    }
    match CompositorSettings::load(&path) {
        (settings, None) => Some(settings.render_gpu.value()),
        (_, Some(_)) => None,
    }
}

/// The window manager's per-user settings file, `%LOCALAPPDATA%\DSA\compositor.json`. Unknown
/// keys are an error, so a misspelt setting is reported rather than silently ignored.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompositorSettings {
    /// The GPU the renderer runs on.
    #[serde(default)]
    pub render_gpu: RenderGpu,
}

impl CompositorSettings {
    /// Parses the settings file's contents.
    pub fn parse(json: &str) -> Result<CompositorSettings, String> {
        serde_json::from_str(json).map_err(|e| format!("compositor.json is not usable: {e}"))
    }

    /// Reads the settings at `path`. A missing file means the defaults. A file that cannot
    /// be read or parsed also gives the defaults, with the reason to log.
    pub fn load(path: &Path) -> (CompositorSettings, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match CompositorSettings::parse(&text) {
                Ok(settings) => (settings, None),
                Err(why) => (
                    CompositorSettings::default(),
                    Some(format!("{why} ({}); using the defaults", path.display())),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (CompositorSettings::default(), None)
            }
            Err(e) => (
                CompositorSettings::default(),
                Some(format!(
                    "could not read {}: {e}; using the defaults",
                    path.display()
                )),
            ),
        }
    }
}

/// The render GPU the window manager uses: the one the service's settings name, or, when the
/// service cannot be asked, the one in `compositor.json` (`file` reads it). Returns the
/// setting and the lines to log about where it came from.
pub fn render_gpu_setting(
    service: Result<String, String>,
    file: impl FnOnce() -> (CompositorSettings, Option<String>),
) -> (RenderGpu, Vec<String>) {
    match service.and_then(|value| RenderGpu::parse(&value)) {
        Ok(setting) => (
            setting,
            vec!["render GPU setting from the DSA service's settings".into()],
        ),
        Err(why) => {
            let (settings, problem) = file();
            let mut notes = vec![format!(
                "the DSA service's settings could not be read ({why}); using compositor.json"
            )];
            notes.extend(problem);
            (settings.render_gpu, notes)
        }
    }
}

/// Where the window manager's settings are: `compositor.json` in `%LOCALAPPDATA%\DSA`, beside
/// the `logs` folder.
pub fn default_settings_file(local_app_data: Option<&Path>) -> PathBuf {
    match local_app_data {
        Some(dir) => crate::paths::UserRoot::in_local_app_data(dir).compositor_settings(),
        None => PathBuf::from("compositor.json"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTEL: Luid = Luid([0x8a, 0x4e, 0x01, 0, 0, 0, 0, 0]);
    const NVIDIA: Luid = Luid([0x2c, 0x51, 0x01, 0, 0, 0, 0, 0]);

    fn laptop() -> Vec<DisplaySource> {
        // The built-in panel is primary and on the integrated GPU; an external monitor to
        // its right is on the discrete one.
        vec![
            DisplaySource {
                adapter: NVIDIA,
                x: 1920,
                y: 0,
            },
            DisplaySource {
                adapter: INTEL,
                x: 0,
                y: 0,
            },
        ]
    }

    #[test]
    fn pr3_render_gpu_defaults_to_the_primary_monitors_adapter() {
        let settings = CompositorSettings::parse("{}").unwrap();
        assert_eq!(settings.render_gpu, RenderGpu::Display);
        assert_eq!(
            choose(&settings.render_gpu, &laptop()),
            GpuRequest::Luid(INTEL)
        );
    }

    #[test]
    fn pr3_render_gpu_setting_chooses_integrated_discrete_or_a_name() {
        let pick = |json: &str| {
            let settings = CompositorSettings::parse(json).unwrap();
            choose(&settings.render_gpu, &laptop())
        };
        assert_eq!(
            pick(r#"{"render_gpu": "display"}"#),
            GpuRequest::Luid(INTEL)
        );
        assert_eq!(
            pick(r#"{"render_gpu": "Integrated"}"#),
            GpuRequest::Integrated
        );
        assert_eq!(pick(r#"{"render_gpu": "DISCRETE"}"#), GpuRequest::Discrete);
        assert_eq!(
            pick(r#"{"render_gpu": " RTX 4050 "}"#),
            GpuRequest::Named("RTX 4050".into())
        );
    }

    #[test]
    fn pr3_bad_render_gpu_setting_is_rejected_and_the_default_used() {
        assert!(CompositorSettings::parse(r#"{"render_gpu": "  "}"#).is_err());
        assert!(CompositorSettings::parse(r#"{"render_gpu": 1}"#).is_err());
        assert!(CompositorSettings::parse(r#"{"render_gpus": "discrete"}"#).is_err());

        let dir = std::env::temp_dir().join(format!("dsa-render-gpu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("compositor.json");
        std::fs::write(&bad, r#"{"render_gpu": ""}"#).unwrap();
        let (settings, why) = CompositorSettings::load(&bad);
        assert_eq!(settings.render_gpu, RenderGpu::Display);
        assert!(why.unwrap().contains("using the defaults"));

        let (settings, why) = CompositorSettings::load(&dir.join("missing.json"));
        assert_eq!(settings, CompositorSettings::default());
        assert!(why.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr17_the_window_manager_takes_the_render_gpu_from_the_service() {
        let file_read = std::cell::Cell::new(false);
        let file = || {
            file_read.set(true);
            (
                CompositorSettings {
                    render_gpu: RenderGpu::Integrated,
                },
                None,
            )
        };
        let (setting, notes) = render_gpu_setting(Ok("discrete".into()), file);
        assert_eq!(setting, RenderGpu::Discrete);
        assert!(notes[0].contains("service"));
        assert!(
            !file_read.get(),
            "the file is not read when the service answers"
        );
    }

    #[test]
    fn fr17_without_the_service_the_window_manager_reads_compositor_json() {
        let (setting, notes) = render_gpu_setting(Err("the pipe is not there".into()), || {
            (
                CompositorSettings {
                    render_gpu: RenderGpu::Named("Arc".into()),
                },
                Some("compositor.json is not usable".into()),
            )
        });
        assert_eq!(setting, RenderGpu::Named("Arc".into()));
        assert!(notes[0].contains("the pipe is not there"));
        assert_eq!(notes[1], "compositor.json is not usable");
    }

    #[test]
    fn fr17_a_render_gpu_chosen_in_compositor_json_is_kept() {
        let dir = std::env::temp_dir().join(format!("dsa-previous-gpu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(previous_render_gpu(&dir), None, "no file, nothing chosen");
        std::fs::create_dir_all(dir.join("DSA")).unwrap();
        std::fs::write(
            dir.join("DSA").join("compositor.json"),
            r#"{"render_gpu": " RTX 4050 "}"#,
        )
        .unwrap();
        assert_eq!(previous_render_gpu(&dir).as_deref(), Some("RTX 4050"));
        std::fs::write(
            dir.join("DSA").join("compositor.json"),
            r#"{"render_gpu": "Discrete"}"#,
        )
        .unwrap();
        assert_eq!(previous_render_gpu(&dir).as_deref(), Some("discrete"));
        std::fs::write(dir.join("DSA").join("compositor.json"), "{").unwrap();
        assert_eq!(
            previous_render_gpu(&dir),
            None,
            "an unusable file chose nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pr3_render_gpu_settings_live_beside_the_compositor_logs() {
        let path = default_settings_file(Some(Path::new("C:/Users/u/AppData/Local")));
        assert!(path.ends_with("DSA/compositor.json"));
    }
}
