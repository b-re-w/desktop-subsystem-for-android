//! What the host renderer is asked to run on: the adapter that drives the primary monitor, or
//! the kind or name the user chose ([`GpuRequest`]), and the log lines that say what was asked
//! for and what the renderer got.
//!
//! An adapter is named by its locally unique ID ([`Luid`]), which Windows gives each adapter and
//! Vulkan reports as `deviceLUID`. Everything here is plain data, tested on every platform; the
//! calls that find the displays and name the adapters are the host's.

use std::fmt;

use super::RenderGpu;

/// An adapter's locally unique ID, 8 bytes as a Windows `LUID` lays them out (`LowPart`
/// then `HighPart`, little endian), which is also how Vulkan reports `deviceLUID`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Luid(pub [u8; 8]);

impl Luid {
    /// From a Windows `LUID`'s two halves.
    pub fn from_parts(low: u32, high: i32) -> Luid {
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&low.to_le_bytes());
        bytes[4..].copy_from_slice(&high.to_le_bytes());
        Luid(bytes)
    }

    /// The `LowPart` half.
    pub fn low(&self) -> u32 {
        u32::from_le_bytes([self.0[0], self.0[1], self.0[2], self.0[3]])
    }

    /// The `HighPart` half.
    pub fn high(&self) -> i32 {
        i32::from_le_bytes([self.0[4], self.0[5], self.0[6], self.0[7]])
    }
}

impl fmt::Display for Luid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08x}:{:08x}", self.high() as u32, self.low())
    }
}

/// One active display source: the desktop area one adapter shows, and where it is on the
/// virtual desktop. The primary monitor's area starts at (0, 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplaySource {
    pub adapter: Luid,
    pub x: i32,
    pub y: i32,
}

/// An adapter's name, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterName {
    pub luid: Luid,
    pub name: String,
}

/// What the renderer is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuRequest {
    /// The GPU with this LUID.
    Luid(Luid),
    /// The first integrated GPU.
    Integrated,
    /// The first discrete GPU.
    Discrete,
    /// The first GPU whose name contains this text, ignoring case.
    Named(String),
    /// Nothing: the renderer ranks the GPUs itself.
    Ranking,
}

/// Turns the setting into a request, given the active display sources. `display` asks for
/// the adapter of the source at (0, 0), the primary monitor; with no such source (no
/// display, or a remote session whose display no GPU drives) it asks for nothing.
pub fn choose(setting: &RenderGpu, sources: &[DisplaySource]) -> GpuRequest {
    match setting {
        RenderGpu::Display => sources
            .iter()
            .find(|source| source.x == 0 && source.y == 0)
            .map(|primary| GpuRequest::Luid(primary.adapter))
            .unwrap_or(GpuRequest::Ranking),
        RenderGpu::Integrated => GpuRequest::Integrated,
        RenderGpu::Discrete => GpuRequest::Discrete,
        RenderGpu::Named(name) => GpuRequest::Named(name.clone()),
    }
}

fn adapter_name(adapters: &[AdapterName], luid: Luid) -> String {
    adapters
        .iter()
        .find(|adapter| adapter.luid == luid)
        .map(|adapter| format!("{} (LUID {luid})", adapter.name))
        .unwrap_or_else(|| format!("the adapter with LUID {luid}"))
}

/// The log line that says what the renderer was asked for and why.
pub fn describe_request(
    setting: &RenderGpu,
    request: &GpuRequest,
    adapters: &[AdapterName],
) -> String {
    match request {
        GpuRequest::Luid(luid) => format!(
            "render GPU setting {setting}: asking the renderer for {}, which drives the \
             primary monitor; task windows on other monitors are rendered there too",
            adapter_name(adapters, *luid)
        ),
        GpuRequest::Ranking => format!(
            "render GPU setting {setting}: no GPU drives the primary monitor, so the renderer \
             ranks the GPUs itself"
        ),
        GpuRequest::Integrated => {
            format!("render GPU setting {setting}: asking the renderer for an integrated GPU")
        }
        GpuRequest::Discrete => {
            format!("render GPU setting {setting}: asking the renderer for a discrete GPU")
        }
        GpuRequest::Named(name) => format!(
            "render GPU setting {setting}: asking the renderer for a GPU whose name contains \
             {name:?}"
        ),
    }
}

/// What the renderer reports about the GPU it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererGpu {
    /// The Vulkan device name.
    pub name: String,
    pub luid: Option<Luid>,
    /// `Some(true)` when it is the GPU asked for, `Some(false)` when none matched and the
    /// renderer ranked them, `None` when nothing was asked.
    pub matched: Option<bool>,
}

/// The log line that names the GPU the renderer runs on. It starts with "rendering on".
pub fn describe_outcome(request: &GpuRequest, gpu: &RendererGpu) -> String {
    let device = match gpu.luid {
        Some(luid) => format!("{} (LUID {luid})", gpu.name),
        None => gpu.name.clone(),
    };
    match (request, gpu.matched) {
        (GpuRequest::Ranking, _) | (_, None) => {
            format!("rendering on {device}, which the renderer ranked first")
        }
        (_, Some(true)) => format!("rendering on {device}, the GPU asked for"),
        (GpuRequest::Luid(luid), Some(false)) => format!(
            "rendering on {device}, which the renderer ranked first: no Vulkan GPU has the \
             primary monitor's adapter LUID {luid}, so frames cross GPUs"
        ),
        (_, Some(false)) => format!(
            "rendering on {device}, which the renderer ranked first: no Vulkan GPU matches \
             the render GPU setting"
        ),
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
    fn pr3_render_gpu_follows_the_primary_monitor_when_it_moves() {
        let sources = vec![
            DisplaySource {
                adapter: INTEL,
                x: -1920,
                y: 0,
            },
            DisplaySource {
                adapter: NVIDIA,
                x: 0,
                y: 0,
            },
        ];
        assert_eq!(
            choose(&RenderGpu::Display, &sources),
            GpuRequest::Luid(NVIDIA)
        );
    }

    #[test]
    fn pr3_render_gpu_falls_back_to_the_ranking_without_a_primary_monitor() {
        assert_eq!(choose(&RenderGpu::Display, &[]), GpuRequest::Ranking);
        let off_origin = [DisplaySource {
            adapter: INTEL,
            x: 10,
            y: 0,
        }];
        assert_eq!(
            choose(&RenderGpu::Display, &off_origin),
            GpuRequest::Ranking
        );
    }

    #[test]
    fn pr3_luid_reads_like_a_windows_luid() {
        let luid = Luid::from_parts(0x0001_4e8a, 0);
        assert_eq!(luid, INTEL);
        assert_eq!(luid.low(), 0x0001_4e8a);
        assert_eq!(luid.high(), 0);
        assert_eq!(luid.to_string(), "00000000:00014e8a");
    }

    #[test]
    fn pr3_the_log_names_the_rendering_gpu_and_why() {
        let adapters = [
            AdapterName {
                luid: INTEL,
                name: "Intel(R) Arc(TM) Graphics".into(),
            },
            AdapterName {
                luid: NVIDIA,
                name: "NVIDIA GeForce RTX 4050 Laptop GPU".into(),
            },
        ];
        let request = choose(&RenderGpu::Display, &laptop());
        let asked = describe_request(&RenderGpu::Display, &request, &adapters);
        assert!(asked.contains("Intel(R) Arc(TM) Graphics (LUID 00000000:00014e8a)"));
        assert!(asked.contains("other monitors"));

        let on = |matched| RendererGpu {
            name: "Intel(R) Arc(TM) Graphics".into(),
            luid: Some(INTEL),
            matched,
        };
        assert_eq!(
            describe_outcome(&request, &on(Some(true))),
            "rendering on Intel(R) Arc(TM) Graphics (LUID 00000000:00014e8a), the GPU asked for"
        );
        let fell_back = describe_outcome(&request, &on(Some(false)));
        assert!(fell_back.starts_with("rendering on "));
        assert!(fell_back.contains("ranked first"));
        assert!(fell_back.contains("00000000:00014e8a"));
        assert!(describe_outcome(&GpuRequest::Ranking, &on(None)).contains("ranked first"));
        assert!(describe_outcome(&GpuRequest::Discrete, &on(Some(false)))
            .contains("no Vulkan GPU matches the render GPU setting"));
    }
}
