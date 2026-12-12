use anyhow::{ensure, Context, Result};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, DXGI_ERROR_NOT_FOUND,
    DXGI_OUTPUT_DESC,
};

pub(crate) struct CaptureOutput {
    pub(crate) factory: IDXGIFactory1,
    pub(crate) adapter: IDXGIAdapter1,
    pub(crate) output: IDXGIOutput,
    pub(crate) desc: DXGI_OUTPUT_DESC,
    pub(crate) adapter_name: String,
}

pub(crate) fn utf16_text(text: &[u16]) -> String {
    String::from_utf16_lossy(&text[..text.iter().position(|&v| v == 0).unwrap_or(text.len())])
}

pub(crate) fn enumerate() -> Result<Vec<CaptureOutput>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
    let mut outputs = Vec::new();
    for index in 0.. {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => return Err(error).context("enumerating DXGI adapters"),
        };
        let adapter_name = match unsafe { adapter.GetDesc1() } {
            Ok(desc) => utf16_text(&desc.Description),
            Err(error) => {
                eprintln!("Reading capture adapter {index}: {error}");
                continue;
            }
        };
        for index in 0.. {
            let output = match unsafe { adapter.EnumOutputs(index) } {
                Ok(output) => output,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(error) => return Err(error).context("enumerating DXGI outputs"),
            };
            let desc = match unsafe { output.GetDesc() } {
                Ok(desc) => desc,
                Err(error) => {
                    eprintln!("Reading capture output {index}: {error}");
                    continue;
                }
            };
            if desc.AttachedToDesktop.as_bool() && !desc.Monitor.0.is_null() {
                outputs.push(CaptureOutput {
                    factory: factory.clone(),
                    adapter: adapter.clone(),
                    output,
                    desc,
                    adapter_name: adapter_name.clone(),
                });
            }
        }
    }
    Ok(outputs)
}

// The Host sends the ordinal and monitor together, so a topology change
// between negotiation and the new worker cannot capture another screen.
pub(crate) fn open_checked(index: u32, monitor: usize) -> Result<CaptureOutput> {
    let output = enumerate()?
        .into_iter()
        .nth(index as usize)
        .context("capture output disappeared")?;
    ensure!(
        output.desc.Monitor.0 as usize == monitor,
        "capture output was replaced"
    );
    Ok(output)
}

pub(crate) fn ensure_current(factory: &IDXGIFactory1) -> Result<()> {
    ensure!(
        unsafe { factory.IsCurrent().as_bool() },
        "capture topology changed (DXGI factory is stale)"
    );
    Ok(())
}

pub(crate) fn matches(
    adapter: &str,
    output: &str,
    adapter_name: Option<&str>,
    output_name: Option<&str>,
) -> bool {
    adapter_name
        .filter(|s| !s.is_empty())
        .is_none_or(|name| name == adapter)
        && output_name.is_none_or(|name| name.eq_ignore_ascii_case(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_filters_use_the_requested_adapter_and_win32_display_name() {
        assert!(matches("GPU 甲", r"\\.\DISPLAY2", Some("GPU 甲"), Some(r"\\.\display2")));
        assert!(!matches("GPU 甲", r"\\.\DISPLAY2", Some("GPU 乙"), None));
        assert!(!matches("GPU 甲", r"\\.\DISPLAY2", None, Some(r"\\.\DISPLAY1")));
        assert!(matches("GPU 甲", r"\\.\DISPLAY2", Some(""), None));
    }

    #[test]
    #[ignore = "requires attached DXGI desktop outputs"]
    fn checked_worker_target_preserves_the_active_monitor_and_adapter() {
        let outputs = enumerate().unwrap();
        assert!(!outputs.is_empty());
        for (index, target) in outputs.iter().enumerate() {
            let monitor = target.desc.Monitor.0 as usize;
            let reopened = open_checked(index as u32, monitor).unwrap();
            assert_eq!(reopened.adapter_name, target.adapter_name);
            assert_eq!(reopened.desc.DeviceName, target.desc.DeviceName);
            assert!(open_checked(index as u32, 0).is_err());
            eprintln!("{} {}", reopened.adapter_name, utf16_text(&reopened.desc.DeviceName));
        }
    }
}
