use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Playing,
    Listening,
    Watching,
    Competing,
}

/// Which text Discord shows under your name in the member list.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum MemberList {
    Name,
    Details,
    State,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Timer {
    Off,
    Elapsed,
    Countdown,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub id: u64,
    pub title: String,
    pub client_id: String,
    pub kind: Kind,
    pub name: String,
    pub details: String,
    pub state: String,
    pub member_list: MemberList,
    pub large_image: String,
    pub large_text: String,
    pub small_image: String,
    pub small_text: String,
    pub timer: Timer,
    /// Minutes already elapsed, or minutes left, depending on the timer.
    pub minutes: u32,
    pub show_party: bool,
    pub party_size: u32,
    pub party_max: u32,
    /// Label and link.
    pub buttons: [(String, String); 2],
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: 0,
            title: "New profile".into(),
            client_id: String::new(),
            kind: Kind::Playing,
            name: String::new(),
            details: String::new(),
            state: String::new(),
            member_list: MemberList::Name,
            large_image: String::new(),
            large_text: String::new(),
            small_image: String::new(),
            small_text: String::new(),
            timer: Timer::Elapsed,
            minutes: 0,
            show_party: false,
            party_size: 1,
            party_max: 4,
            buttons: Default::default(),
        }
    }
}

pub fn valid_id(id: &str) -> bool {
    (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

impl Profile {
    /// The first thing Discord would refuse, if any.
    pub fn problem(&self) -> Option<String> {
        let id = self.client_id.trim();
        if id.is_empty() {
            return Some("Add an application ID to start".into());
        }
        if !valid_id(id) {
            return Some("The application ID should be 17 to 20 digits".into());
        }
        for (label, text) in [
            ("Name", &self.name),
            ("Details", &self.details),
            ("State", &self.state),
            ("Large image text", &self.large_text),
            ("Small image text", &self.small_text),
        ] {
            // Discord counts like JavaScript, where most emoji are 2 long.
            match text.trim().encode_utf16().count() {
                1 => return Some(format!("{label} needs at least 2 characters")),
                129.. => return Some(format!("{label} is too long, emoji count double")),
                _ => {}
            }
        }
        for (label, image) in [("large", &self.large_image), ("small", &self.small_image)] {
            if image.trim().encode_utf16().count() > 300 {
                return Some(format!("The {label} image link is over 300 characters"));
            }
        }
        if self.show_party && self.party_size > self.party_max {
            return Some("The party has more people than it can hold".into());
        }
        if self.timer == Timer::Countdown && self.minutes == 0 {
            return Some("Set how many minutes the countdown lasts".into());
        }
        for (i, (label, url)) in self.buttons.iter().enumerate() {
            let (label, url, n) = (label.trim(), url.trim(), i + 1);
            if label.is_empty() != url.is_empty() {
                return Some(format!("Button {n} needs both a label and a link"));
            }
            if label.encode_utf16().count() > 32 {
                return Some(format!("The label of button {n} is too long, emoji count double"));
            }
            let address = url.strip_prefix("https://").or(url.strip_prefix("http://"));
            if !url.is_empty() && address.is_none_or(|a| a.is_empty() || a.contains(' ')) {
                return Some(format!(
                    "The link of button {n} should look like https://example.com"
                ));
            }
        }
        None
    }

    /// Start and end of the timer in milliseconds, for a presence set at `set_at`.
    pub fn times(&self, set_at: i64) -> (Option<i64>, Option<i64>) {
        let length = i64::from(self.minutes) * 60_000;
        match self.timer {
            Timer::Off => (None, None),
            Timer::Elapsed => (Some(set_at - length), None),
            Timer::Countdown => (Some(set_at), Some(set_at + length)),
        }
    }

    /// The activity object of Discord's SET_ACTIVITY command. Discord rejects
    /// empty strings, so blank fields are left out.
    pub fn activity(&self, set_at: i64) -> Value {
        let mut activity = json!({
            "type": match self.kind {
                Kind::Playing => 0,
                Kind::Listening => 2,
                Kind::Watching => 3,
                Kind::Competing => 5,
            },
            "status_display_type": match self.member_list {
                MemberList::Name => 0,
                MemberList::State => 1,
                MemberList::Details => 2,
            },
        });
        for (path, text) in [
            ("/name", &self.name),
            ("/details", &self.details),
            ("/state", &self.state),
            ("/assets/large_image", &self.large_image),
            ("/assets/large_text", &self.large_text),
            ("/assets/small_image", &self.small_image),
            ("/assets/small_text", &self.small_text),
        ] {
            let text = text.trim();
            if !text.is_empty() {
                match path.strip_prefix("/assets/") {
                    Some(key) => activity["assets"][key] = text.into(),
                    None => activity[&path[1..]] = text.into(),
                }
            }
        }
        let (start, end) = self.times(set_at);
        if let Some(start) = start {
            activity["timestamps"]["start"] = start.into();
        }
        if let Some(end) = end {
            activity["timestamps"]["end"] = end.into();
        }
        if self.show_party {
            activity["party"] = json!({ "id": format!("party-{}", self.id), "size": [self.party_size, self.party_max] });
        }
        let buttons: Vec<Value> = self
            .buttons
            .iter()
            .filter(|(label, _)| !label.trim().is_empty())
            .map(|(label, url)| json!({ "label": label.trim(), "url": url.trim() }))
            .collect();
        if !buttons.is_empty() {
            activity["buttons"] = buttons.into();
        }
        activity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_fields_are_left_out() {
        let profile = Profile { timer: Timer::Off, state: "  ".into(), ..Default::default() };
        assert_eq!(profile.activity(0), json!({ "type": 0, "status_display_type": 0 }));
    }

    #[test]
    fn filled_profile_matches_discords_format() {
        let profile = Profile {
            id: 7,
            kind: Kind::Listening,
            details: "Song".into(),
            large_image: "cover".into(),
            timer: Timer::Countdown,
            minutes: 3,
            show_party: true,
            buttons: [("Open".into(), "https://example.com".into()), Default::default()],
            ..Default::default()
        };
        assert_eq!(
            profile.activity(1000),
            json!({
                "type": 2,
                "status_display_type": 0,
                "details": "Song",
                "assets": { "large_image": "cover" },
                "timestamps": { "start": 1000, "end": 181_000 },
                "party": { "id": "party-7", "size": [1, 4] },
                "buttons": [{ "label": "Open", "url": "https://example.com" }],
            })
        );
    }

    #[test]
    fn problems_are_caught_before_sending() {
        let good = Profile { client_id: "123456789012345678".into(), ..Default::default() };
        assert_eq!(good.problem(), None);
        assert!(Profile { client_id: "abc".into(), ..good.clone() }.problem().is_some());
        assert!(Profile { details: "x".into(), ..good.clone() }.problem().is_some());
        assert!(Profile { timer: Timer::Countdown, ..good.clone() }.problem().is_some());
        assert_eq!(Profile { details: "🎵".into(), ..good.clone() }.problem(), None);
        assert_eq!(Profile { details: "🎵".repeat(64), ..good.clone() }.problem(), None);
        assert!(Profile { details: "🎵".repeat(65), ..good.clone() }.problem().is_some());
        assert_eq!(Profile { large_image: "x".repeat(300), ..good.clone() }.problem(), None);
        assert!(Profile { small_image: "x".repeat(301), ..good.clone() }.problem().is_some());
        for (label, url, fine) in [
            ("Open", "https://example.com", true),
            ("Open", "", false),
            ("", "https://example.com", false),
            ("Open", "https://", false),
            ("Open", "example.com", false),
            ("Open", "https://two words", false),
        ] {
            let buttons = [(label.into(), url.into()), Default::default()];
            assert_eq!(Profile { buttons, ..good.clone() }.problem().is_none(), fine, "{url}");
        }
    }
}
