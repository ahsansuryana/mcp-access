//! Thin OS helpers: open a URL, show a fatal error, show a toast. Windows specifics stay here so
//! porting later means touching one file.

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Open `url` in the default browser. Only ever called with URLs this program builds.
pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let (verb, target) = (wide("open"), wide(url));
        // SAFETY: both buffers are NUL-terminated and outlive the call; null pointers are
        // documented as "no window / no parameters / default directory".
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success.
        if (result as usize) <= 32 {
            tracing::warn!("could not open the browser (code {})", result as usize);
        }
    }
    #[cfg(not(windows))]
    {
        if let Err(e) = std::process::Command::new("xdg-open").arg(url).spawn() {
            tracing::warn!("could not open the browser: {e}");
        }
    }
}

/// Show a blocking error box. Without it a double-clicked `.exe` that fails to start would
/// vanish without a trace.
pub fn fatal_dialog(title: &str, message: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let (title, message) = (wide(title), wide(message));
        // SAFETY: both buffers are NUL-terminated and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    #[cfg(not(windows))]
    eprintln!("{title}: {message}");
}

/// Show a desktop notification. Failures are logged and otherwise ignored.
pub fn toast(title: &str, body: &str) {
    #[cfg(windows)]
    {
        use tauri_winrt_notification::{Duration, Toast};
        // The PowerShell app id is used because an unpackaged program has no registered id of
        // its own (D-023).
        let result = Toast::new(Toast::POWERSHELL_APP_ID)
            .title(title)
            .text1(body)
            .duration(Duration::Short)
            .show();
        if let Err(e) = result {
            tracing::warn!("toast failed: {e}");
        }
    }
    #[cfg(not(windows))]
    tracing::info!("toast: {title}: {body}");
}

/// Put `text` on the clipboard, kept out of clipboard history and cloud sync on Windows because
/// the MCP URL contains the secret.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use arboard::SetExtWindows;
        clipboard
            .set()
            .exclude_from_history()
            .exclude_from_cloud()
            .text(text.to_string())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        clipboard
            .set_text(text.to_string())
            .map_err(|e| e.to_string())
    }
}
