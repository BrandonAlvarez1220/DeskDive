//! Fixed native launchers only. Never pass model text to a command interpreter
//! or let a child inherit the MCP transport.
use std::process::Stdio;

use tokio::process::Command;
use url::Url;

use super::*;

pub(super) fn focused(observation: &Observation, target: &str) -> bool {
    observation.active_window.as_ref().is_some_and(|window| {
        !target.is_empty()
            && (window.id == target
                || window.title.eq_ignore_ascii_case(target)
                || window
                    .app
                    .as_deref()
                    .is_some_and(|app| app.eq_ignore_ascii_case(target)))
    })
}

/// The folder a spoken or typed name refers to, as a Windows shell location.
/// `Some("")` is File Explorer itself. Names are matched in English and
/// Spanish, without accents or case, because models pass the user's words.
pub(super) fn known_folder(target: &str) -> Option<&'static str> {
    let name: String = target
        .trim()
        .trim_matches(|c: char| c == '"' || c == '\'')
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' => 'u',
            other => other,
        })
        .collect();
    let name = name
        .strip_prefix("carpeta de ")
        .or_else(|| name.strip_prefix("la carpeta de "))
        .or_else(|| name.strip_prefix("mis "))
        .or_else(|| name.strip_prefix("my "))
        .unwrap_or(&name)
        .trim();
    Some(match name {
        "explorer"
        | "explorer.exe"
        | "file explorer"
        | "windows explorer"
        | "explorador"
        | "explorador de archivos"
        | "explorador de windows"
        | "this pc"
        | "este equipo" => "",
        "downloads" | "descargas" => "shell:Downloads",
        "documents" | "documentos" => "shell:Personal",
        "pictures" | "images" | "imagenes" | "fotos" => "shell:My Pictures",
        "desktop" | "escritorio" => "shell:Desktop",
        "music" | "musica" => "shell:My Music",
        "videos" => "shell:My Video",
        _ => return None,
    })
}

/// Turn the friendlier intents a voice model reaches for into the fixed native
/// launches below. The user's words only ever become one URL-encoded argument.
pub(super) fn rewrite(intent: &str, target: &str) -> Option<(&'static str, String)> {
    let query = target.trim();
    let encoded = || url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    Some(match intent {
        "launch_app" if browser(query) => ("open_url", "https://www.google.com".into()),
        "search_web" if !query.is_empty() => (
            "open_url",
            format!("https://www.google.com/search?q={}", encoded()),
        ),
        "search_youtube" if !query.is_empty() => (
            "open_url",
            format!("https://www.youtube.com/results?search_query={}", encoded()),
        ),
        "search_spotify" if !query.is_empty() => (
            "open_spotify",
            format!("spotify:search:{}", encoded().replace('+', "%20")),
        ),
        _ => return None,
    })
}

/// Whether an application name means "the web browser" rather than a product.
fn browser(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "browser"
            | "web browser"
            | "default browser"
            | "internet"
            | "navegador"
            | "navegador web"
            | "el navegador"
            | "explorador web"
    )
}

pub(super) async fn launch(intent: &str, target: &str) -> Result<(), ControlError> {
    let mut command = launcher(intent, target)?;
    // explorer.exe reports exit code 1 even when the window opens.
    let checked = command.as_std().get_program() != "explorer.exe";
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|err| DesktopError::Unavailable(err.to_string()))?;
    if checked && !status.success() {
        return Err(DesktopError::Backend(format!("{intent} failed: {status}")).into());
    }
    Ok(())
}

fn launcher(intent: &str, target: &str) -> Result<Command, ControlError> {
    if target.trim().is_empty()
        || target.trim().starts_with('-')
        || target.contains(char::is_control)
    {
        return Err(ControlError::InvalidRequest("Invalid native target".into()));
    }
    if intent == "open_url"
        && !Url::parse(target)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.has_host())
    {
        return Err(ControlError::InvalidRequest(
            "Expected an HTTP or HTTPS URL".into(),
        ));
    }
    if intent == "open_spotify" && !target.starts_with("spotify:search:") {
        return Err(ControlError::InvalidRequest(
            "Expected a Spotify search".into(),
        ));
    }
    if intent == "open_folder" && known_folder(target).is_none() {
        return Err(ControlError::InvalidRequest(
            "Unknown folder. Use Downloads, Documents, Pictures, Desktop, Music, Videos or File Explorer"
                .into(),
        ));
    }
    if intent == "launch_app" && target.contains(['/', '\\']) {
        return Err(ControlError::InvalidRequest(
            "Expected an application name".into(),
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let mut command;
    #[cfg(target_os = "linux")]
    {
        command = match intent {
            "open_url" | "open_spotify" => Command::new("xdg-open"),
            "launch_app" => Command::new("gtk-launch"),
            "focus_window" => {
                let mut focus = Command::new("wmctrl");
                focus.arg("-a");
                focus
            }
            _ => return Err(ControlError::InvalidRequest("Unknown intent".into())),
        };
        command.arg(target);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if intent == "open_folder" {
        return Err(
            DesktopError::Unavailable("open_folder is available on Windows only".into()).into(),
        );
    }
    #[cfg(target_os = "macos")]
    {
        command = Command::new("open");
        if intent != "open_url" {
            command.arg("-a");
        }
        command.arg(target);
    }
    #[cfg(target_os = "windows")]
    {
        let folder = match intent {
            "open_folder" | "launch_app" => known_folder(target),
            _ => None,
        };
        if let Some(folder) = folder {
            command = Command::new("explorer.exe");
            if !folder.is_empty() {
                command.arg(folder);
            }
        } else if intent == "open_spotify" {
            command = Command::new("explorer.exe");
            command.arg(target);
        } else if intent == "focus_window" {
            command = Command::new("powershell.exe");
            command.env("DESKDIVE_FOCUS", target).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "if (!(New-Object -ComObject WScript.Shell).AppActivate($env:DESKDIVE_FOCUS)) { exit 1 }",
            ]);
        } else if intent == "launch_app" {
            command = Command::new("powershell.exe");
            command.env("DESKDIVE_APP", target).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$t = $env:DESKDIVE_APP.Trim(); \
                 $exts = @($env:PATHEXT -split ';' | Where-Object { $_ }); \
                 $cmd = Get-Command -Name $t -CommandType Application -ErrorAction SilentlyContinue | Where-Object { $_.Source -and (Test-Path -LiteralPath $_.Source -PathType Leaf) -and ($exts -contains [System.IO.Path]::GetExtension($_.Source)) } | Select-Object -First 1; \
                 if ($cmd) { try { Start-Process -FilePath $cmd.Source -ErrorAction Stop; exit 0 } catch { exit 1 } }; \
                 $exe = if ($t -match '\\.exe$') { $t } else { $t + '.exe' }; \
                 foreach ($root in @('HKCU:', 'HKLM:')) { \
                     $p = (Get-ItemProperty -LiteralPath ($root + '\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\' + $exe) -ErrorAction SilentlyContinue).'(default)'; \
                     if ($p) { \
                         $p = [Environment]::ExpandEnvironmentVariables($p.Trim('\"')); \
                         if (Test-Path -LiteralPath $p -PathType Leaf) { try { Start-Process -FilePath $p -ErrorAction Stop; exit 0 } catch { exit 1 } } \
                     } \
                 }; \
                 $apps = @(Get-StartApps); \
                 $app = $apps | Where-Object { $_.AppID -ieq $t } | Select-Object -First 1; \
                 if (-not $app) { $app = $apps | Where-Object { $_.Name -ieq $t } | Select-Object -First 1 }; \
                 if (-not $app) { $app = $apps | Where-Object { $_.Name.IndexOf($t, [System.StringComparison]::OrdinalIgnoreCase) -ge 0 } | Select-Object -First 1 }; \
                 if ($app) { $arg = 'shell:AppsFolder\\' + $app.AppID; Start-Process -FilePath explorer.exe -ArgumentList ('\"' + $arg.Replace('\"', '\"\"') + '\"'); exit 0 }; \
                 exit 1",
            ]);
        } else {
            command = Command::new("explorer.exe");
            command.arg(target);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    return Err(DesktopError::Unavailable(format!("Unsupported intent: {intent}")).into());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn native_commands_keep_targets_in_one_argument() {
        for (intent, target, program, args) in [
            (
                "open_url",
                "https://example.org/?a=1&b=2",
                "xdg-open",
                vec!["https://example.org/?a=1&b=2"],
            ),
            (
                "launch_app",
                "org.example.Editor",
                "gtk-launch",
                vec!["org.example.Editor"],
            ),
            (
                "focus_window",
                "Draft & Notes",
                "wmctrl",
                vec!["-a", "Draft & Notes"],
            ),
        ] {
            let command = launcher(intent, target).unwrap();
            assert_eq!(command.as_std().get_program(), program);
            assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), args);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_launch_app_passes_target_via_env_to_powershell() {
        let chrome = launcher("launch_app", "Google Chrome").unwrap();
        let firefox = launcher("launch_app", "Mozilla Firefox").unwrap();
        let chrome_cmd = chrome.as_std();
        let firefox_cmd = firefox.as_std();
        assert_eq!(chrome_cmd.get_program(), "powershell.exe");
        assert_eq!(firefox_cmd.get_program(), "powershell.exe");
        let chrome_envs: Vec<_> = chrome_cmd.get_envs().collect();
        let firefox_envs: Vec<_> = firefox_cmd.get_envs().collect();
        assert!(chrome_envs.contains(&(
            std::ffi::OsStr::new("DESKDIVE_APP"),
            Some(std::ffi::OsStr::new("Google Chrome"))
        )));
        assert!(firefox_envs.contains(&(
            std::ffi::OsStr::new("DESKDIVE_APP"),
            Some(std::ffi::OsStr::new("Mozilla Firefox"))
        )));
        assert_eq!(
            chrome_cmd.get_args().collect::<Vec<_>>(),
            firefox_cmd.get_args().collect::<Vec<_>>()
        );

        let url = launcher("open_url", "https://example.org").unwrap();
        assert_eq!(url.as_std().get_program(), "explorer.exe");
    }

    #[test]
    fn friendly_intents_become_fixed_launches() {
        assert_eq!(
            rewrite("search_youtube", "Bad Bunny & co"),
            Some((
                "open_url",
                "https://www.youtube.com/results?search_query=Bad+Bunny+%26+co".into()
            ))
        );
        assert_eq!(
            rewrite("search_spotify", "La Bamba"),
            Some(("open_spotify", "spotify:search:La%20Bamba".into()))
        );
        assert_eq!(
            rewrite("launch_app", "Navegador"),
            Some(("open_url", "https://www.google.com".into()))
        );
        assert_eq!(rewrite("launch_app", "Spotify"), None);
        assert_eq!(rewrite("search_web", "  "), None);
        assert!(launcher("open_spotify", "spotify:search:x").is_ok());
        assert!(matches!(
            launcher("open_spotify", "spotify:user:x"),
            Err(ControlError::InvalidRequest(_))
        ));
    }

    #[test]
    fn known_folders_match_english_and_spanish_names() {
        for (target, folder) in [
            ("Descargas", Some("shell:Downloads")),
            ("la carpeta de descargas", Some("shell:Downloads")),
            ("Downloads", Some("shell:Downloads")),
            ("Mis Documentos", Some("shell:Personal")),
            ("Imágenes", Some("shell:My Pictures")),
            ("Explorador de archivos", Some("")),
            ("File Explorer", Some("")),
            ("Spotify", None),
        ] {
            assert_eq!(known_folder(target), folder, "{target}");
        }
        assert!(matches!(
            launcher("open_folder", "Spotify"),
            Err(ControlError::InvalidRequest(_))
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_folders_open_in_explorer() {
        let downloads = launcher("open_folder", "Descargas").unwrap();
        assert_eq!(downloads.as_std().get_program(), "explorer.exe");
        assert_eq!(
            downloads.as_std().get_args().collect::<Vec<_>>(),
            ["shell:Downloads"]
        );
        let explorer = launcher("launch_app", "Explorador de archivos").unwrap();
        assert_eq!(explorer.as_std().get_program(), "explorer.exe");
        assert_eq!(explorer.as_std().get_args().count(), 0);
    }

    #[test]
    fn invalid_targets_are_rejected_before_creating_a_native_command() {
        for (intent, target) in [
            ("open_url", "file:///tmp/document"),
            ("open_url", "text without a scheme"),
            ("launch_app", "/tmp/program"),
            ("launch_app", "-h"),
            ("launch_app", " -h"),
            ("focus_window", "  "),
            ("focus_window", "foo\nbar"),
        ] {
            assert!(matches!(
                launcher(intent, target),
                Err(ControlError::InvalidRequest(_))
            ));
        }
    }
}
