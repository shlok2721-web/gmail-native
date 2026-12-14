//! Makes the app show up as a normal application on every desktop, by itself.
//!
//! Every time the window starts, a background thread checks that this executable has an
//! application entry and an icon, and creates or repairs them when they are missing or point
//! somewhere else (the binary was moved, or reinstalled elsewhere). Nothing needs an installer,
//! administrator rights or `sudo`; everything lives inside the user's own profile:
//!
//! * **Linux:** `~/.local/share/applications/<APP_ID>.desktop` plus the icon (SVG and a PNG)
//!   under `~/.local/share/icons/hicolor`. Skipped when a system-wide entry (a distribution
//!   package) already exists, inside Flatpak and Snap, and an AppImage is registered by the path
//!   of the AppImage file rather than its temporary mount.
//! * **Windows:** a Start Menu shortcut (`Gmail Native.lnk`) with an `.ico` icon, made through
//!   the PowerShell that ships with Windows.
//! * **macOS:** `~/Applications/Gmail Native.app`, a small bundle whose launcher starts this
//!   executable, with an `.icns` icon, so the app appears in Launchpad, Spotlight and the Dock.
//!
//! The same check also sets the background notifier (`gmail-native --background`) to start when
//! the person logs in, so new-mail notifications work after a reboot without ever opening the
//! window first. It is a login entry with no menu entry of its own:
//!
//! * **Linux:** `~/.config/autostart/<APP_ID>-notifier.desktop` (XDG autostart).
//! * **Windows:** a shortcut in the Startup folder.
//! * **macOS:** a LaunchAgent, `~/Library/LaunchAgents/<APP_ID>.notifier.plist`.
//!
//! The notifier itself does nothing (and exits at once) when background mode is off or nobody is
//! signed in, so the entry is harmless until it is wanted. If the person deletes the login entry
//! on purpose, it is not created again; `GMAIL_NATIVE_NO_AUTOSTART=1` skips it altogether.
//!
//! The icon is drawn in code ([`icon_rgba`]) and the Windows and macOS icon containers are
//! assembled by hand around PNG data, so no extra dependency is needed.
//!
//! Best effort: any failure is only logged. Set `GMAIL_NATIVE_NO_INTEGRATION=1` to turn it off.

use std::path::Path;
use std::{fs, io};

/// The Linux icon, the same file the installers and packages ship.
pub const ICON_SVG: &str =
    include_str!("../data/icons/hicolor/scalable/apps/io.github.gmailnative.GmailNative.svg");
/// The Linux menu entry template; only its `Exec=` line is rewritten.
pub const DESKTOP_TEMPLATE: &str =
    include_str!("../data/desktop/io.github.gmailnative.GmailNative.desktop");

/// `gmail-native --register`: do the registration now, without opening a window, and exit.
/// The installers run this so the menu entry, the icon and the notifier's login entry exist
/// right after installing, before the app has ever been started.
pub const REGISTER_FLAG: &str = "--register";

/// Registers this executable right away. Returns whether anything was created or changed.
pub fn register_now() -> io::Result<bool> {
    if std::env::var_os("GMAIL_NATIVE_NO_INTEGRATION").is_some() {
        return Ok(false);
    }
    register_platform(&std::env::current_exe()?)
}

/// Starts the check on its own thread so the window never waits for it.
pub fn ensure_registered() {
    let spawned = std::thread::Builder::new()
        .name("gmail-native-integration".into())
        .spawn(|| {
            match register_now() {
                Ok(true) => tracing::info!("registered the application entry and icon"),
                Ok(false) => tracing::debug!("application entry already up to date"),
                Err(error) => tracing::warn!(%error, "could not register the application entry"),
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the integration thread");
    }
}

// ---- the icon -------------------------------------------------------------------------------

/// The app icon (a red rounded square with a white envelope) as straight RGBA, `n` x `n`.
pub fn icon_rgba(n: u32) -> Vec<u8> {
    let size = n as usize;
    let scale = n as f32 / 64.0;
    let red = [0xc5, 0x22, 0x1f];
    let mut rgba = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            // Work in a fixed 64 x 64 design space whatever the output size is.
            let u = (x as f32 + 0.5) / scale;
            let v = (y as f32 + 0.5) / scale;
            let mut px = [0u8; 4];
            let dx = (u - 32.0).abs() - 24.0;
            let dy = (v - 32.0).abs() - 24.0;
            let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - 8.0;
            let cover = (0.5 - outside * scale).clamp(0.0, 1.0);
            if cover > 0.0 {
                px = [red[0], red[1], red[2], (cover * 255.0) as u8];
            }
            if (14.0..50.0).contains(&u) && (20.0..44.0).contains(&v) {
                px = [255, 255, 255, 255];
                let t = (u - 14.0) / 36.0;
                let flap = 20.0 + 12.0 * (1.0 - (2.0 * t - 1.0).abs());
                if v >= flap && v < flap + 3.0 {
                    px = [red[0], red[1], red[2], 255];
                }
            }
            let i = (y * size + x) * 4;
            rgba[i..i + 4].copy_from_slice(&px);
        }
    }
    rgba
}

/// The icon as a PNG file of `n` x `n` pixels.
pub fn icon_png(n: u32) -> Option<Vec<u8>> {
    let image = image::RgbaImage::from_raw(n, n, icon_rgba(n))?;
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

/// Wraps one 256 x 256 PNG in a Windows `.ico` container (PNG payloads are valid since
/// Windows Vista).
pub fn ico_from_png(png: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + png.len());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&1u16.to_le_bytes()); // one image
    out.push(0); // width 256 is written as 0
    out.push(0); // height 256 is written as 0
    out.push(0); // no palette
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&(png.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes()); // data starts right after the 22-byte header
    out.extend_from_slice(png);
    out
}

/// Builds a macOS `.icns` file from `(chunk type, PNG)` pairs, e.g. `(*b"ic08", png256)`.
pub fn icns_from_pngs(chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let body: usize = chunks.iter().map(|(_, png)| 8 + png.len()).sum();
    let mut out = Vec::with_capacity(8 + body);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&((8 + body) as u32).to_be_bytes());
    for (kind, png) in chunks {
        out.extend_from_slice(kind);
        out.extend_from_slice(&((8 + png.len()) as u32).to_be_bytes());
        out.extend_from_slice(png);
    }
    out
}

// ---- helpers --------------------------------------------------------------------------------

/// Writes `bytes` to `path` unless the file already holds exactly that. Returns whether it wrote.
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if fs::read(path).is_ok_and(|existing| existing == bytes) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(true)
}

/// The value of a `.desktop` file's `Exec=` line for `path`, or `None` when the path holds a
/// character that cannot be written safely (`%`, `$`, quotes, backslash, back-tick, control
/// characters). Paths with spaces and similar are quoted.
pub fn desktop_exec(path: &str) -> Option<String> {
    if path.is_empty()
        || path
            .chars()
            .any(|c| matches!(c, '"' | '`' | '$' | '\\' | '%') || c.is_control())
    {
        return None;
    }
    let needs_quotes = path.chars().any(|c| " '><~|&;*?#()".contains(c));
    Some(if needs_quotes {
        format!("\"{path}\"")
    } else {
        path.to_owned()
    })
}

/// `template` with its `Exec=` line pointing at `exec` (an absolute path, so the entry works
/// even when the binary is not on the desktop session's `PATH`).
pub fn desktop_entry(template: &str, exec: &str) -> String {
    let mut out = template
        .lines()
        .map(|line| {
            if line.starts_with("Exec=") {
                format!("Exec={exec}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    out.push('\n');
    out
}

/// `text` as one single-quoted POSIX shell word.
pub fn shell_single_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The Linux login entry that starts the notifier. `exec` comes from [`desktop_exec`].
pub fn autostart_entry(exec: &str) -> String {
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name=Gmail Native notifier\n\
Comment=Shows new-mail notifications while the window is closed\n\
Exec={exec} {flag}\n\
Icon={id}\n\
Terminal=false\n\
NoDisplay=true\n\
X-GNOME-Autostart-enabled=true\n\
X-GNOME-Autostart-Delay=10\n",
        flag = crate::ipc::BACKGROUND_FLAG,
        id = crate::APP_ID,
    )
}

/// The macOS LaunchAgent that starts the notifier at login. It is not restarted when it
/// exits (it exits by design while background mode is off).
pub fn launch_agent_plist(exe: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n\
  <key>Label</key><string>{label}</string>\n\
  <key>ProgramArguments</key>\n  <array>\n    <string>{exe}</string>\n    <string>{flag}</string>\n  </array>\n\
  <key>RunAtLoad</key><true/>\n\
  <key>KeepAlive</key><false/>\n\
  <key>ProcessType</key><string>Background</string>\n\
  <key>LimitLoadToSessionType</key><string>Aqua</string>\n\
</dict>\n</plist>\n",
        label = xml_escape(&format!("{}.notifier", crate::APP_ID)),
        exe = xml_escape(exe),
        flag = crate::ipc::BACKGROUND_FLAG,
    )
}

/// Remembers that the login entry has been created once. After that, an entry that is gone was
/// removed by the person on purpose and is left alone; one that exists is kept up to date.
#[cfg(any(unix, windows))]
fn autostart_marker() -> std::path::PathBuf {
    crate::platform::data_dir().join("autostart.marker")
}

#[cfg(any(unix, windows))]
fn autostart_wanted(entry_exists: bool) -> bool {
    std::env::var_os("GMAIL_NATIVE_NO_AUTOSTART").is_none()
        && (entry_exists || !autostart_marker().exists())
}

#[cfg(any(unix, windows))]
fn autostart_done() {
    let _ = write_if_changed(&autostart_marker(), b"1\n");
}

// ---- Linux (and other freedesktop systems) --------------------------------------------------

#[cfg(all(unix, not(target_os = "macos")))]
fn system_entry_exists() -> bool {
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let user = dirs::data_dir();
    dirs.split(':')
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|dir| Some(dir) != user.as_ref())
        .any(|dir| dir.join(format!("applications/{}.desktop", crate::APP_ID)).is_file())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn quietly(program: &str, args: &[&std::ffi::OsStr]) {
    use std::process::{Command, Stdio};
    let _ = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(all(unix, not(target_os = "macos")))]
fn register_platform(exe: &Path) -> io::Result<bool> {
    if std::env::var_os("FLATPAK_ID").is_some() || std::env::var_os("SNAP").is_some() {
        return Ok(false);
    }
    // An AppImage runs from a temporary mount; the file the person double-clicked is what
    // the entries have to start.
    let exe = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_file())
        .unwrap_or_else(|| exe.to_path_buf());
    let Some(exec) = exe.to_str().and_then(desktop_exec) else {
        tracing::warn!("the executable path cannot be written to a .desktop file; not registering");
        return Ok(false);
    };
    let mut changed = false;
    // A distribution package ships the menu entry itself; do not add a second one.
    if !system_entry_exists() {
        changed |= register_menu_entry(&exec)?;
    }
    changed |= register_autostart(&exec)?;
    Ok(changed)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn register_menu_entry(exec: &str) -> io::Result<bool> {
    let Some(data) = dirs::data_dir() else {
        return Ok(false);
    };
    let app_id = crate::APP_ID;
    let icons = data.join("icons/hicolor");
    let apps = data.join("applications");
    let mut changed = write_if_changed(
        &icons.join(format!("scalable/apps/{app_id}.svg")),
        ICON_SVG.as_bytes(),
    )?;
    if let Some(png) = icon_png(256) {
        changed |= write_if_changed(&icons.join(format!("256x256/apps/{app_id}.png")), &png)?;
    }
    changed |= write_if_changed(
        &apps.join(format!("{app_id}.desktop")),
        desktop_entry(DESKTOP_TEMPLATE, exec).as_bytes(),
    )?;
    if changed {
        // Desktops that watch these folders pick the change up on their own; these help the
        // ones that keep a cache. Both tools are optional.
        quietly("update-desktop-database", &[apps.as_os_str()]);
        quietly(
            "gtk-update-icon-cache",
            &[
                std::ffi::OsStr::new("-f"),
                std::ffi::OsStr::new("-t"),
                icons.as_os_str(),
            ],
        );
    }
    Ok(changed)
}

/// A distribution package may ship the login entry in `/etc/xdg/autostart`.
#[cfg(all(unix, not(target_os = "macos")))]
fn system_autostart_exists() -> bool {
    let dirs = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/etc/xdg".to_owned());
    dirs.split(':')
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .any(|dir| {
            dir.join(format!("autostart/{}-notifier.desktop", crate::APP_ID))
                .is_file()
        })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn register_autostart(exec: &str) -> io::Result<bool> {
    if system_autostart_exists() {
        return Ok(false);
    }
    let Some(config) = dirs::config_dir() else {
        return Ok(false);
    };
    let path = config
        .join("autostart")
        .join(format!("{}-notifier.desktop", crate::APP_ID));
    if !autostart_wanted(path.is_file()) {
        return Ok(false);
    }
    let changed = write_if_changed(&path, autostart_entry(exec).as_bytes())?;
    autostart_done();
    Ok(changed)
}

// ---- Windows ----------------------------------------------------------------------------------

/// Creates or replaces a `.lnk` through the PowerShell that ships with Windows.
#[cfg(windows)]
fn make_shortcut(
    lnk: &Path,
    exe: &Path,
    arguments: &str,
    icon: &Path,
    description: &str,
) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SCRIPT: &str = "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:GN_LNK);\
        $s.TargetPath=$env:GN_EXE;$s.WorkingDirectory=$env:GN_DIR;\
        $s.Arguments=[string]$env:GN_ARGS;\
        $s.IconLocation=$env:GN_ICO;$s.Description=$env:GN_DESC;$s.Save()";

    if let Some(parent) = lnk.parent() {
        fs::create_dir_all(parent)?;
    }
    let status = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            SCRIPT,
        ])
        .env("GN_LNK", lnk)
        .env("GN_EXE", exe)
        .env("GN_DIR", exe.parent().unwrap_or_else(|| Path::new(".")))
        .env("GN_ARGS", arguments)
        .env("GN_ICO", icon)
        .env("GN_DESC", description)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if !status.success() || !lnk.is_file() {
        return Err(io::Error::other("PowerShell could not create the shortcut"));
    }
    Ok(())
}

#[cfg(windows)]
fn register_platform(exe: &Path) -> io::Result<bool> {
    let Some(appdata) = std::env::var_os("APPDATA").map(std::path::PathBuf::from) else {
        return Ok(false);
    };
    let programs = appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs");
    let dir = crate::platform::data_dir();
    let ico = dir.join("gmail-native.ico");
    let png = icon_png(256).ok_or_else(|| io::Error::other("could not draw the icon"))?;
    let icon_changed = write_if_changed(&ico, &ico_from_png(&png))?;
    let exe_line = format!("{}\n", exe.display());
    let mut changed = false;

    // The Start Menu entry.
    let lnk = programs.join(format!("{}.lnk", crate::APP_NAME));
    let stamp = dir.join("integration.stamp");
    let want = format!("{}\n{exe_line}", env!("CARGO_PKG_VERSION"));
    if icon_changed
        || !lnk.is_file()
        || !fs::read_to_string(&stamp).is_ok_and(|text| text == want)
    {
        make_shortcut(
            &lnk,
            exe,
            "",
            &ico,
            "A small, private, native Gmail client",
        )?;
        fs::write(&stamp, want)?;
        changed = true;
    }

    // The login entry for the notifier: a shortcut in the Startup folder.
    let startup_lnk = programs
        .join("Startup")
        .join(format!("{} notifier.lnk", crate::APP_NAME));
    let startup_stamp = dir.join("autostart.stamp");
    let startup_current =
        fs::read_to_string(&startup_stamp).is_ok_and(|text| text == exe_line);
    if autostart_wanted(startup_lnk.is_file()) && (!startup_lnk.is_file() || !startup_current) {
        make_shortcut(
            &startup_lnk,
            exe,
            crate::ipc::BACKGROUND_FLAG,
            &ico,
            "Shows new-mail notifications while the window is closed",
        )?;
        fs::write(&startup_stamp, exe_line)?;
        autostart_done();
        changed = true;
    }
    Ok(changed)
}

// ---- macOS ------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn register_platform(exe: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    let exe_text = exe.to_string_lossy();
    let Some(home) = dirs::home_dir() else {
        return Ok(false);
    };
    let mut changed = false;

    // Already running from inside an application bundle: it has its own entry and icon.
    if !exe_text.contains(".app/Contents/MacOS/") {
        let bundle = home
            .join("Applications")
            .join(format!("{}.app", crate::APP_NAME));
        let contents = bundle.join("Contents");
        let version = env!("CARGO_PKG_VERSION");

        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n\
  <key>CFBundleName</key><string>{name}</string>\n\
  <key>CFBundleDisplayName</key><string>{name}</string>\n\
  <key>CFBundleIdentifier</key><string>{id}</string>\n\
  <key>CFBundleExecutable</key><string>gmail-native-launcher</string>\n\
  <key>CFBundleIconFile</key><string>AppIcon</string>\n\
  <key>CFBundlePackageType</key><string>APPL</string>\n\
  <key>CFBundleVersion</key><string>{version}</string>\n\
  <key>CFBundleShortVersionString</key><string>{version}</string>\n\
  <key>NSHighResolutionCapable</key><true/>\n\
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>\n\
</dict>\n</plist>\n",
            name = xml_escape(crate::APP_NAME),
            id = xml_escape(crate::APP_ID),
        );
        let launcher = format!("#!/bin/sh\nexec {} \"$@\"\n", shell_single_quote(&exe_text));

        changed |= write_if_changed(&contents.join("Info.plist"), plist.as_bytes())?;
        let launcher_path = contents.join("MacOS/gmail-native-launcher");
        changed |= write_if_changed(&launcher_path, launcher.as_bytes())?;
        fs::set_permissions(&launcher_path, fs::Permissions::from_mode(0o755))?;

        let chunks: Vec<([u8; 4], Vec<u8>)> =
            [(*b"ic07", 128), (*b"ic08", 256), (*b"ic09", 512)]
                .into_iter()
                .filter_map(|(kind, px)| icon_png(px).map(|png| (kind, png)))
                .collect();
        changed |= write_if_changed(
            &contents.join("Resources/AppIcon.icns"),
            &icns_from_pngs(&chunks),
        )?;
    }

    // The login entry for the notifier. launchd loads it at the next login.
    let agent = home
        .join("Library/LaunchAgents")
        .join(format!("{}.notifier.plist", crate::APP_ID));
    if autostart_wanted(agent.is_file()) {
        changed |= write_if_changed(&agent, launch_agent_plist(&exe_text).as_bytes())?;
        autostart_done();
    }
    Ok(changed)
}

// ---- anything else ----------------------------------------------------------------------------

#[cfg(not(any(unix, windows)))]
fn register_platform(_exe: &Path) -> io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_paths_are_quoted_or_refused() {
        assert_eq!(
            desktop_exec("/home/a/.local/bin/gmail-native").as_deref(),
            Some("/home/a/.local/bin/gmail-native")
        );
        assert_eq!(
            desktop_exec("/home/a b/gmail-native").as_deref(),
            Some("\"/home/a b/gmail-native\"")
        );
        assert!(desktop_exec("/tmp/100%/gmail-native").is_none());
        assert!(desktop_exec("/tmp/$HOME/gmail-native").is_none());
        assert!(desktop_exec("").is_none());
    }

    #[test]
    fn the_template_keeps_everything_but_its_exec_line() {
        let entry = desktop_entry(DESKTOP_TEMPLATE, "/opt/gn/gmail-native");
        assert!(entry.contains("\nExec=/opt/gn/gmail-native\n"));
        assert!(!entry.contains("Exec=gmail-native\n"));
        assert!(entry.contains("Icon=io.github.gmailnative.GmailNative"));
        assert!(entry.ends_with('\n'));
    }

    #[test]
    fn shell_words_survive_single_quotes() {
        assert_eq!(shell_single_quote("/a/b"), "'/a/b'");
        assert_eq!(shell_single_quote("/it's"), "'/it'\\''s'");
    }

    #[test]
    fn login_entries_start_the_notifier_with_the_background_flag() {
        let entry = autostart_entry("\"/opt/my app/gmail-native\"");
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=\"/opt/my app/gmail-native\" --background\n"));
        assert!(entry.contains("\nNoDisplay=true\n"));

        let plist = launch_agent_plist("/Users/a&b/gmail-native");
        assert!(plist.contains("<string>/Users/a&amp;b/gmail-native</string>"));
        assert!(plist.contains("<string>--background</string>"));
        assert!(plist.contains("<key>RunAtLoad</key><true/>"));
        assert!(plist.contains("<key>KeepAlive</key><false/>"));
    }

    #[test]
    fn icon_is_drawn_at_any_size() {
        for n in [16u32, 64, 256] {
            let rgba = icon_rgba(n);
            assert_eq!(rgba.len(), (n * n * 4) as usize);
            // The rounded corner is mostly transparent (a tiny icon's corner pixel is only
            // partly outside the curve), the middle is opaque.
            assert!(rgba[3] < 128, "corner alpha {} at {n}px", rgba[3]);
            let middle = ((n / 2 * n + n / 2) * 4) as usize;
            assert_eq!(rgba[middle + 3], 255);
        }
        let png = icon_png(32).expect("a png");
        assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
    }

    #[test]
    fn ico_and_icns_containers_have_valid_headers() {
        let png = vec![1, 2, 3, 4];
        let ico = ico_from_png(&png);
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(u32::from_le_bytes(ico[14..18].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 22);
        assert_eq!(&ico[22..], &png[..]);

        let icns = icns_from_pngs(&[(*b"ic08", png.clone())]);
        assert_eq!(&icns[..4], b"icns");
        assert_eq!(u32::from_be_bytes(icns[4..8].try_into().unwrap()), 20);
        assert_eq!(&icns[8..12], b"ic08");
        assert_eq!(u32::from_be_bytes(icns[12..16].try_into().unwrap()), 12);
    }
}
