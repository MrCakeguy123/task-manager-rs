//! Windows notifications that stay in the notification list until they are read.

use windows::core::{Interface, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

/// The same name as in the shortcut that setup makes.
const APP: &str = "TaskManagerRS";

fn escape(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).map(|c| match c {
        '&' => "&amp;".into(),
        '<' => "&lt;".into(),
        '>' => "&gt;".into(),
        '"' => "&quot;".into(),
        c => c.to_string(),
    }).collect()
}

fn xml(title: &str, text: &str) -> String {
    format!("<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>", escape(title), escape(text))
}

/// Shows a notification. `clicked` runs on another thread when the user chooses it.
pub fn show(title: &str, text: &str, clicked: impl Fn() + Send + Sync + 'static) -> windows::core::Result<ToastNotification> {
    // Without setup there is no shortcut that tells Windows the name to show.
    taskmgr_core::util::set_user_string(&format!("Software\\Classes\\AppUserModelId\\{APP}"), "DisplayName", "Task Manager")?;
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml(title, text)))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        clicked();
        Ok(())
    }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP))?.Show(&toast)?;
    toast.cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_break_the_notification() {
        let x = xml("A \"fan\" <b> & more\u{1}", "ok");
        assert!(x.contains("A &quot;fan&quot; &lt;b&gt; &amp; more<"));
        XmlDocument::new().unwrap().LoadXml(&HSTRING::from(x)).unwrap();
    }
}
