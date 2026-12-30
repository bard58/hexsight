//! The notification icon has its own window so the menu does not block the app.
use crate::i18n::{Key, Lang};
use std::ptr::{null, null_mut};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::SeqCst},
    mpsc,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

const ICON: u32 = WM_APP + 1;
const OPEN: u32 = 1;
const QUIT: u32 = 2;

struct State {
    main: isize,
    ctx: egui::Context,
    turkish: AtomicBool,
    ready: AtomicBool,
    quit: AtomicBool,
    restart: u32,
}

pub struct Tray {
    state: Arc<State>,
    window: isize,
    thread: Option<std::thread::JoinHandle<()>>,
    pending: bool,
}

fn hide_step(pending: bool, minimized: bool, ready: bool) -> (bool, bool) {
    (pending && !minimized, pending && minimized && ready)
}

impl Tray {
    pub fn start(main: isize, lang: Lang, ctx: egui::Context) -> Option<Self> {
        let restart = unsafe { RegisterWindowMessageW(windows_sys::w!("TaskbarCreated")) };
        if restart == 0 {
            return None;
        }
        let state = Arc::new(State {
            main,
            ctx,
            restart,
            turkish: AtomicBool::new(lang == Lang::Tr),
            ready: AtomicBool::new(false),
            quit: AtomicBool::new(false),
        });
        let worker = state.clone();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || unsafe {
                // A top-level window receives the broadcast when Explorer restarts.
                let hwnd = CreateWindowExW(
                    0,
                    windows_sys::w!("STATIC"),
                    windows_sys::w!("Hexsight tray"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                if hwnd.is_null() {
                    return;
                }
                if SetWindowSubclass(hwnd, Some(callback), 1, Arc::as_ptr(&worker) as usize) == 0 {
                    DestroyWindow(hwnd);
                    return;
                }
                worker.add(hwnd);
                if tx.send(hwnd as isize).is_ok() {
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                Shell_NotifyIconW(NIM_DELETE, &icon(hwnd));
                RemoveWindowSubclass(hwnd, Some(callback), 1);
                DestroyWindow(hwnd);
            })
            .ok()?;
        let window = rx.recv().ok()?;
        Some(Self {
            state,
            window,
            thread: Some(thread),
            pending: false,
        })
    }

    pub fn request_hide(&mut self) {
        self.pending = true;
    }

    pub fn sync(&mut self, minimized: bool, lang: Lang) {
        self.state.turkish.store(lang == Lang::Tr, SeqCst);
        let (pending, hide) = hide_step(self.pending, minimized, self.state.ready.load(SeqCst));
        self.pending = pending;
        if hide {
            let hwnd = self.state.main as HWND;
            unsafe {
                // A restore can arrive before egui sees the last minimize event.
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_HIDE);
                    // Explorer can restart while the window closes.
                    if !self.state.ready.load(SeqCst) {
                        ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
                    }
                }
            }
        }
    }

    pub fn quit(&self) -> bool {
        self.state.quit.load(SeqCst)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.window as _, WM_CANCELMODE, 0, 0);
            PostMessageW(self.window as _, WM_CLOSE, 0, 0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: ICON,
        hIcon: unsafe { LoadIconW(GetModuleHandleW(null()), 1 as _) },
        ..Default::default()
    };
    for (dst, src) in data.szTip.iter_mut().zip("Hexsight".encode_utf16()) {
        *dst = src;
    }
    data
}

impl State {
    fn add(&self, hwnd: HWND) {
        let data = icon(hwnd);
        let ready = !data.hIcon.is_null()
            && unsafe {
                Shell_NotifyIconW(NIM_ADD, &data) != 0 || Shell_NotifyIconW(NIM_MODIFY, &data) != 0
            };
        self.ready.store(ready, SeqCst);
        if !ready {
            unsafe {
                if IsWindowVisible(self.main as _) == 0 && IsIconic(self.main as _) != 0 {
                    ShowWindowAsync(self.main as _, SW_SHOWMINNOACTIVE);
                }
            }
        }
    }

    fn open(&self) {
        unsafe {
            ShowWindow(self.main as _, SW_RESTORE);
            SetForegroundWindow(self.main as _);
        }
    }
}

fn labels(lang: Lang) -> [&'static str; 2] {
    [lang.t(Key::TrayOpen), lang.t(Key::TrayQuit)]
}

fn menu(hwnd: HWND, lang: Lang) -> u32 {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }
        for (id, text) in [OPEN, QUIT].into_iter().zip(labels(lang)) {
            let wide: Vec<_> = text.encode_utf16().chain([0]).collect();
            AppendMenuW(menu, MF_STRING, id as usize, wide.as_ptr());
        }
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        choice as u32
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    data: usize,
) -> isize {
    // The thread owns the Arc until it removes this callback.
    let state = unsafe { &*(data as *const State) };
    match msg {
        WM_CLOSE => unsafe { PostQuitMessage(0) },
        m if m == state.restart => state.add(hwnd),
        ICON => match l as u32 {
            WM_LBUTTONUP => state.open(),
            WM_RBUTTONUP => {
                let lang = if state.turkish.load(SeqCst) {
                    Lang::Tr
                } else {
                    Lang::En
                };
                match menu(hwnd, lang) {
                    OPEN => state.open(),
                    QUIT => {
                        state.quit.store(true, SeqCst);
                        state.ctx.request_repaint();
                    }
                    _ => {}
                }
            }
            _ => {}
        },
        _ => return unsafe { DefSubclassProc(hwnd, msg, w, l) },
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hide_after_minimizing_with_an_icon() {
        assert_eq!(hide_step(true, false, true), (true, false));
        assert_eq!(hide_step(false, true, true), (false, false));
        assert_eq!(hide_step(true, true, false), (false, false));
        assert_eq!(hide_step(true, true, true), (false, true));
    }

    #[test]
    fn menu_uses_the_app_language() {
        assert_eq!(labels(Lang::En), ["Open Hexsight", "Quit"]);
        assert_eq!(labels(Lang::Tr), ["Hexsight’ı aç", "Çıkış"]);
    }
}
