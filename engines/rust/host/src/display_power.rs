use std::{marker::PhantomData, mem::size_of, rc::Rc};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
};
use windows_sys::Win32::{
    System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    },
    UI::WindowsAndMessaging::{
        SendNotifyMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND,
    },
};

pub(crate) fn wake() {
    unsafe {
        if SetThreadExecutionState(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) == 0 {
            eprintln!("Could not request display wake");
        }
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER as usize, -1);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

// Win32 tracks this request on the thread that owns the capture loop.
pub(crate) struct DisplayAwake(PhantomData<Rc<()>>);

impl DisplayAwake {
    pub(crate) fn acquire() -> Option<Self> {
        if unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        } == 0
        {
            eprintln!("Could not keep the capture display awake");
            return None;
        }
        Some(Self(PhantomData))
    }
}

impl Drop for DisplayAwake {
    fn drop(&mut self) {
        if unsafe { SetThreadExecutionState(ES_CONTINUOUS) } == 0 {
            eprintln!("Could not release the capture display power request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses a real Windows thread execution state"]
    fn display_request_is_present_inside_the_capture_scope_and_released_on_exit() {
        std::thread::spawn(|| {
            let awake = DisplayAwake::acquire().expect("display power request was refused");
            let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED) };
            assert_ne!(previous & ES_DISPLAY_REQUIRED, 0);
            drop(awake);
            let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            assert_ne!(previous, 0);
            assert_eq!(previous & ES_DISPLAY_REQUIRED, 0);
        })
        .join()
        .unwrap();
    }
}
