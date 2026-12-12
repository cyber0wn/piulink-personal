use crate::{D3dPresenter, VideoColor};
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CombineRgn, CreateRectRgn, DeleteObject, IntersectRect, SetWindowRgn, ValidateRect,
            RGN_DIFF,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
};

/// A video-only child window. The parent owns playback UI, input and the letterbox rectangle.
pub struct VideoSurface {
    window: HWND,
    presenter: Option<D3dPresenter>,
    viewport: RECT,
    visible: bool,
    clip: Option<([i32; 2], [Option<[i32; 4]>; 3])>,
}

impl VideoSurface {
    /// # Safety
    /// Call on the parent's window thread and drop before the parent window is destroyed.
    pub unsafe fn new(parent: HWND, region: RECT, color: VideoColor) -> io::Result<Self> {
        let size = dimensions(region)?;
        if parent.is_null() || IsWindow(parent) == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let name = w!("PiuLinkD3dVideoSurface");
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: name,
            ..Default::default()
        };
        // Registration is shared by every player viewport within this process.
        let _ = RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY,
            name,
            null(),
            WS_CHILD | WS_DISABLED,
            region.left,
            region.top,
            size.0 as i32,
            size.1 as i32,
            parent,
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut surface = Self {
            window,
            presenter: None,
            viewport: region,
            visible: false,
            clip: None,
        };
        surface.presenter = Some(
            D3dPresenter::new(windows::Win32::Foundation::HWND(window), size, color)
                .map_err(io::Error::other)?,
        );
        Ok(surface)
    }

    pub fn present(&mut self, bytes: &[u8], source: (u32, u32), region: RECT) -> io::Result<()> {
        self.present_with_vsync(bytes, source, region, true)
    }

    pub fn present_with_vsync(
        &mut self,
        bytes: &[u8],
        source: (u32, u32),
        region: RECT,
        vsync: bool,
    ) -> io::Result<()> {
        let size = dimensions(region)?;
        if !rect_eq(self.viewport, region) {
            if unsafe {
                SetWindowPos(
                    self.window,
                    null_mut(),
                    region.left,
                    region.top,
                    size.0 as i32,
                    size.1 as i32,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            self.viewport = region;
        }
        self.renderer()?
            .present_with_vsync(bytes, source, size, vsync)
            .map_err(io::Error::other)?;
        if !self.visible {
            unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
            self.visible = true;
        }
        Ok(())
    }

    pub fn hide(&mut self) {
        unsafe { ShowWindow(self.window, SW_HIDE) };
        self.visible = false;
    }

    pub fn monitor_changed(&mut self) -> io::Result<()> {
        self.renderer()?
            .configure_color_space()
            .map_err(io::Error::other)
    }

    /// Leave areas occupied by the parent's control and statistics overlays visible.
    pub fn clip_overlays(&mut self, area: RECT, overlays: [Option<RECT>; 3]) -> io::Result<()> {
        let (width, height) = dimensions(area)?;
        let cuts = overlays.map(|overlay| {
            let mut clipped = RECT::default();
            (unsafe { IntersectRect(&mut clipped, &area, &overlay?) } != 0).then(|| {
                [
                    clipped.left - area.left,
                    clipped.top - area.top,
                    clipped.right - area.left,
                    clipped.bottom - area.top,
                ]
            })
        });
        let next = ([width as i32, height as i32], cuts);
        if self.clip == Some(next) || (self.clip.is_none() && cuts == [None; 3]) {
            return Ok(());
        }
        unsafe {
            if cuts == [None; 3] {
                if SetWindowRgn(self.window, null_mut(), 1) == 0 {
                    return Err(io::Error::last_os_error());
                }
                self.clip = None;
                return Ok(());
            }
            let region = CreateRectRgn(0, 0, width as i32, height as i32);
            if region.is_null() {
                return Err(io::Error::last_os_error());
            }
            for [left, top, right, bottom] in cuts.into_iter().flatten() {
                let cut = CreateRectRgn(left, top, right, bottom);
                let result = if cut.is_null() {
                    0
                } else {
                    let result = CombineRgn(region, region, cut, RGN_DIFF);
                    DeleteObject(cut);
                    result
                };
                if result == 0 {
                    DeleteObject(region);
                    return Err(io::Error::last_os_error());
                }
            }
            if SetWindowRgn(self.window, region, 1) == 0 {
                DeleteObject(region);
                return Err(io::Error::last_os_error());
            }
        }
        self.clip = Some(next);
        Ok(())
    }

    fn renderer(&mut self) -> io::Result<&mut D3dPresenter> {
        self.presenter
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected.into())
    }
}

impl Drop for VideoSurface {
    fn drop(&mut self) {
        drop(self.presenter.take());
        unsafe { DestroyWindow(self.window) };
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            ValidateRect(window, null());
            0
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

fn rect_eq(a: RECT, b: RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

fn dimensions(area: RECT) -> io::Result<(u32, u32)> {
    let width = area.right.saturating_sub(area.left);
    let height = area.bottom.saturating_sub(area.top);
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok((width as u32, height as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a DXGI graphics adapter and a Win32 desktop"]
    fn child_presents_and_resizes_without_taking_parent_hit_tests() {
        struct Parent(HWND);

        impl Drop for Parent {
            fn drop(&mut self) {
                unsafe { DestroyWindow(self.0) };
            }
        }

        unsafe {
            let parent = Parent(CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                320,
                240,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            ));
            assert!(!parent.0.is_null());
            let mut region = RECT {
                left: 16,
                top: 24,
                right: 176,
                bottom: 114,
            };
            let mut surface =
                VideoSurface::new(parent.0, region, VideoColor::Bt709Limited).unwrap();
            let size = (128, 72);
            let black = vec![128; (size.0 * size.1 * 3 / 2) as usize];
            surface.present(&black, size, region).unwrap();
            assert_eq!(
                SendMessageW(surface.window, WM_NCHITTEST, 0, 0),
                HTTRANSPARENT as isize
            );
            region.right += 80;
            region.bottom += 45;
            surface.present(&black, size, region).unwrap();
            surface
                .clip_overlays(
                    region,
                    [
                        Some(RECT {
                            left: 28,
                            top: 30,
                            right: 70,
                            bottom: 42,
                        }),
                        None,
                        Some(RECT {
                            left: 135,
                            top: 103,
                            right: 195,
                            bottom: 130,
                        }),
                    ],
                )
                .unwrap();
            use windows_sys::Win32::Graphics::Gdi::{GetWindowRgn, PtInRegion};
            let shape = CreateRectRgn(0, 0, 0, 0);
            assert!(!shape.is_null());
            assert!(GetWindowRgn(surface.window, shape) > 0);
            assert_eq!(PtInRegion(shape, 20, 10), 0);
            assert_eq!(PtInRegion(shape, 130, 90), 0);
            assert_ne!(PtInRegion(shape, 70, 20), 0);
            DeleteObject(shape);
            surface.clip_overlays(region, [None; 3]).unwrap();
            assert!(surface.visible);
            surface.hide();
            assert!(!surface.visible);
        }
    }
}
