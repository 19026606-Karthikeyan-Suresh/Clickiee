use super::WinRtSession;
use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::DateTime as WindowsTime,
    UI::Notifications::{NotificationSetting, ScheduledToastNotification, ToastNotificationManager, ToastNotifier},
    core::HSTRING,
};

/// When to show reminders: each lead before the deadline that is still ahead,
/// or one soon if every lead has already passed. Nothing once the deadline is
/// past, or when no lead times are set.
pub fn deliveries(due: DateTime<Utc>, now: DateTime<Utc>, leads_min: &[u32]) -> Vec<DateTime<Utc>> {
    if due <= now || leads_min.is_empty() { return Vec::new(); }
    let mut times: Vec<_> = leads_min.iter()
        .map(|lead| due - Duration::minutes(i64::from(*lead)))
        .filter(|time| *time > now + Duration::seconds(30))
        .collect();
    times.sort_unstable();
    times.dedup();
    if times.is_empty() { times.push((now + Duration::seconds(5)).min(due)); }
    times
}

fn notifier(app_id: &str) -> windows::core::Result<ToastNotifier> {
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))
}

/// Removes every scheduled toast of this event (they share a group).
fn clear(notifier: &ToastNotifier, id: Uuid) -> windows::core::Result<()> {
    let group = HSTRING::from(id.simple().to_string());
    for item in notifier.GetScheduledToastNotifications()? {
        if item.Group()? == group { notifier.RemoveFromSchedule(&item)?; }
    }
    Ok(())
}

pub fn schedule(app_id: &str, id: Uuid, at: &[DateTime<Utc>], title: &str, due: &str) -> windows::core::Result<()> {
    let _runtime = WinRtSession::new().ok_or_else(windows::core::Error::from_thread)?;
    let notifier = notifier(app_id)?;
    if notifier.Setting()? != NotificationSetting::Enabled {
        return Err(windows::core::Error::new(windows::core::HRESULT(0x80070005u32 as i32), "Notifications are disabled"));
    }
    // A retry starts from nothing, so no reminder is doubled.
    clear(&notifier, id)?;
    let group = HSTRING::from(id.simple().to_string());
    for (index, at) in at.iter().enumerate() {
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#))?;
        let elements = xml.GetElementsByTagName(&HSTRING::from("text"))?;
        for (i, value) in [title, due].into_iter().enumerate() {
            elements.Item(i as u32)?.AppendChild(&xml.CreateTextNode(&HSTRING::from(value))?)?;
        }
        // WinRT uses 100 ns ticks since 1601-01-01 UTC.
        let time = WindowsTime { UniversalTime: (at.timestamp() + 11_644_473_600) * 10_000_000 + i64::from(at.timestamp_subsec_nanos() / 100) };
        let toast = ScheduledToastNotification::CreateScheduledToastNotification(&xml, time)?;
        toast.SetId(&HSTRING::from(index.to_string()))?;
        toast.SetGroup(&group)?;
        if let Err(error) = notifier.AddToSchedule(&toast) {
            let _ = clear(&notifier, id);
            return Err(error);
        }
    }
    Ok(())
}

pub fn cancel(app_id: &str, id: Uuid) -> windows::core::Result<()> {
    let _runtime = WinRtSession::new().ok_or_else(windows::core::Error::from_thread)?;
    clear(&notifier(app_id)?, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> { text.parse().unwrap() }
    const NOW: &str = "2026-12-06T00:00:00Z";

    #[test]
    fn both_leads_ahead_are_scheduled() {
        let times = deliveries(at("2026-12-14T14:00:00Z"), at(NOW), &[1440, 60]);
        assert_eq!(times, [at("2026-12-13T14:00:00Z"), at("2026-12-14T13:00:00Z")]);
    }

    #[test]
    fn only_the_remaining_lead_is_scheduled() {
        let times = deliveries(at("2026-12-06T10:00:00Z"), at(NOW), &[1440, 60]);
        assert_eq!(times, [at("2026-12-06T09:00:00Z")]);
    }

    #[test]
    fn a_close_deadline_gets_one_reminder_soon() {
        let times = deliveries(at("2026-12-06T00:30:00Z"), at(NOW), &[1440, 60]);
        assert_eq!(times, [at(NOW) + Duration::seconds(5)]);
        let tight = deliveries(at("2026-12-06T00:00:03Z"), at(NOW), &[60]);
        assert_eq!(tight, [at("2026-12-06T00:00:03Z")]);
    }

    #[test]
    fn a_passed_deadline_has_no_reminders() {
        assert!(deliveries(at(NOW), at(NOW), &[1440, 60]).is_empty());
        assert!(deliveries(at("2026-12-05T00:00:00Z"), at(NOW), &[]).is_empty());
    }

    #[test]
    fn duplicate_and_unordered_leads_are_merged() {
        let times = deliveries(at("2026-12-14T14:00:00Z"), at(NOW), &[60, 1440, 60, 1440]);
        assert_eq!(times.len(), 2);
        assert!(times[0] < times[1]);
    }

    #[test]
    fn no_leads_means_no_reminders() {
        assert!(deliveries(at("2026-12-14T14:00:00Z"), at(NOW), &[]).is_empty());
    }
}
