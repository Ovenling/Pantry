//! Silent notification-center messages for the per-user Pantry installation.
use windows::{
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{ToastNotification, ToastNotificationManager},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, Result, h},
};

pub fn show(summary: &str, body: &str) -> Result<()> {
    // SAFETY: This runs on Pantry's notification worker. All WinRT objects
    // are dropped before uninitializing the same apartment, including on error.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let result = send(summary, body);
    // SAFETY: Paired with the successful initialization above.
    unsafe { RoUninitialize() };
    result
}

fn content(summary: &str, body: &str) -> Result<XmlDocument> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(h!(r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual><audio silent="true"/></toast>"#))?;
    // Insert user-supplied diagnostics as text nodes, never as markup.
    let text = xml.GetElementsByTagName(h!("text"))?;
    text.Item(0)?.SetInnerText(&HSTRING::from(summary))?;
    text.Item(1)?.SetInnerText(&HSTRING::from(body))?;
    Ok(xml)
}

fn send(summary: &str, body: &str) -> Result<()> {
    let toast = ToastNotification::CreateToastNotification(&content(summary, body)?)?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(h!("ing.ovenl.pantry"))?;
    notifier.Show(&toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_preserves_unicode_and_markup_as_plain_text() {
        // SAFETY: The test thread uses a balanced WinRT apartment.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).unwrap() };
        {
            let xml = content("Pantry <shelf>", "Пример & <text>detail</text>").unwrap();
            let text = xml.GetElementsByTagName(h!("text")).unwrap();
            assert_eq!(text.Length().unwrap(), 2);
            assert_eq!(text.Item(0).unwrap().InnerText().unwrap(), "Pantry <shelf>");
            assert_eq!(
                text.Item(1).unwrap().InnerText().unwrap(),
                "Пример & <text>detail</text>"
            );
        }
        // SAFETY: The document has been dropped on this thread.
        unsafe { RoUninitialize() };
    }
}
