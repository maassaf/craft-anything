//! A banner from the system when work ends while the person is in another program. Windows only
//! for now: elsewhere the taskbar or dock flash is all there is.

use crate::Process;
use std::time::Duration;

/// Windows' own toast, shown by Windows PowerShell, which needs nothing installed. The words are
/// passed in the environment, never put into the script.
const SCRIPT: &str = "\
[void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]
$x=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$t=$x.GetElementsByTagName('text')
[void]$t.Item(0).AppendChild($x.CreateTextNode('Craft Anything'))
[void]$t.Item(1).AppendChild($x.CreateTextNode($env:CRAFT_NOTICE))
$app='{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show([Windows.UI.Notifications.ToastNotification]::new($x))";

pub fn show(body: String) {
    if !cfg!(windows) {
        return;
    }
    let shown = std::thread::Builder::new().name("notify".into()).spawn(move || {
        let run = Process::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env("CRAFT_NOTICE", body)
            .timeout(Duration::from_secs(30))
            .stdout_cap(4096)
            .run();
        if let Err(e) = run {
            log::warn!("the notification couldn't be shown: {e}");
        }
    });
    if let Err(e) = shown {
        log::warn!("the notification couldn't be shown: {e}");
    }
}
