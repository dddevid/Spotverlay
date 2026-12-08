use std::collections::HashMap;
use std::sync::OnceLock;
use tokio::sync::Mutex;
use zbus::{proxy, zvariant::OwnedValue, Connection};

use super::NowPlayingInfo;

const MPRIS_PREFIX: &str = "org.mpris.mediaplayer2.";

const PREFERRED_PLAYERS: &[&str] = &[
    "spotify",
    "spotifast",
    "spotlight",
    "applemusic",
    "musly",
    "ncspot",
    "spotifyd",
    "spotify_player",
    "tidal",
    "cider",
    "youtube-music",
    "pear-desktop",
    "rhythmbox",
    "elisa",
    "amberol",
    "audacious",
    "clementine",
    "strawberry",
    "vlc",
    "mpv",
];

#[proxy(
    interface = "org.mpris.MediaPlayer2.Player",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait MprisPlayer {
    #[zbus(property)]
    fn playback_status(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn metadata(&self) -> zbus::Result<HashMap<String, OwnedValue>>;
}

fn cached_connection() -> &'static Mutex<Option<Connection>> {
    static CONN: OnceLock<Mutex<Option<Connection>>> = OnceLock::new();
    CONN.get_or_init(|| Mutex::new(None))
}

async fn list_mpris_names() -> Option<(Connection, Vec<String>)> {
    let mut guard = cached_connection().lock().await;
    if let Some(conn) = guard.as_ref() {
        if let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await {
            if let Ok(names) = dbus.list_names().await {
                return Some((conn.clone(), filter_mpris_names(&names)));
            }
        }
        *guard = None;
    }

    let conn = Connection::session().await.ok()?;
    let dbus = zbus::fdo::DBusProxy::new(&conn).await.ok()?;
    let names = dbus.list_names().await.ok()?;
    *guard = Some(conn.clone());
    Some((conn, filter_mpris_names(&names)))
}

fn filter_mpris_names(names: &[zbus::names::OwnedBusName]) -> Vec<String> {
    names
        .iter()
        .map(|n| n.as_str())
        .filter(|n| n.to_lowercase().starts_with(MPRIS_PREFIX))
        .map(|n| n.to_string())
        .collect()
}

fn player_priority(bus_name: &str, is_playing: bool) -> u32 {
    let lower = bus_name.to_lowercase();
    let suffix = lower.strip_prefix(MPRIS_PREFIX).unwrap_or(&lower);
    let is_preferred = PREFERRED_PLAYERS
        .iter()
        .any(|p| suffix == *p || suffix.starts_with(&format!("{p}.")));

    let base = if is_playing { 100 } else { 0 };
    let player_bonus = if is_preferred { 10 } else { 0 };
    base + player_bonus
}

pub async fn get_now_playing() -> Option<NowPlayingInfo> {
    let (conn, candidates) = list_mpris_names().await?;
    let mut best: Option<(u32, NowPlayingInfo)> = None;

    for bus_name in candidates {
        let Ok(builder) = MprisPlayerProxy::builder(&conn).destination(bus_name.as_str()) else {
            continue;
        };
        let Ok(proxy) = builder.build().await else {
            continue;
        };
        let Ok(status) = proxy.playback_status().await else {
            continue;
        };
        if status == "Stopped" {
            continue;
        }
        let Ok(metadata) = proxy.metadata().await else {
            continue;
        };

        let title = get_string(&metadata, "xesam:title");
        let artist = get_artist(&metadata);
        if title.is_none() && artist.is_none() {
            continue;
        }

        let album = get_string(&metadata, "xesam:album");
        let art_url = get_string(&metadata, "mpris:artUrl")
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"));
        let is_playing = status == "Playing";
        let score = player_priority(&bus_name, is_playing);

        let info = NowPlayingInfo {
            title,
            artist,
            album,
            playing: is_playing,
            art_url,
        };

        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, info));
        }
    }

    best.map(|(_, info)| info)
}

fn get_string(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    let val = map.get(key)?;
    if let Ok(s) = val.downcast_ref::<&str>() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn get_artist(map: &HashMap<String, OwnedValue>) -> Option<String> {
    let val = map.get("xesam:artist")?;
    if let Ok(arr) = val.downcast_ref::<zbus::zvariant::Array>() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|v| {
                v.downcast_ref::<&str>()
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .collect();
        if !parts.is_empty() {
            return Some(parts.join(", "));
        }
    }
    get_string(map, "xesam:artist")
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    #[test]
    fn prioritizes_playing_and_preferred_players() {
        let playing_spotify = player_priority("org.mpris.MediaPlayer2.spotify", true);
        let paused_spotify = player_priority("org.mpris.MediaPlayer2.spotify", false);
        let playing_browser = player_priority("org.mpris.MediaPlayer2.chromium.instance123", true);
        let paused_browser = player_priority("org.mpris.MediaPlayer2.firefox.instance9", false);

        assert!(playing_spotify > playing_browser);
        assert!(playing_browser > paused_spotify);
        assert!(paused_spotify > paused_browser);
    }

    #[test]
    fn parses_mpris_metadata_strings_and_artist_array() {
        let mut map = HashMap::new();
        map.insert(
            "xesam:title".to_string(),
            OwnedValue::try_from(Value::from("  Track Name  ")).unwrap(),
        );
        map.insert(
            "xesam:album".to_string(),
            OwnedValue::try_from(Value::from("Album")).unwrap(),
        );
        map.insert(
            "mpris:artUrl".to_string(),
            OwnedValue::try_from(Value::from("https://i.scdn.co/image/abc")).unwrap(),
        );
        map.insert(
            "xesam:artist".to_string(),
            OwnedValue::try_from(Value::from(vec!["Artist One", "Artist Two"])).unwrap(),
        );

        assert_eq!(get_string(&map, "xesam:title").as_deref(), Some("Track Name"));
        assert_eq!(get_string(&map, "xesam:album").as_deref(), Some("Album"));
        assert_eq!(
            get_string(&map, "mpris:artUrl").as_deref(),
            Some("https://i.scdn.co/image/abc")
        );
        assert_eq!(get_artist(&map).as_deref(), Some("Artist One, Artist Two"));
    }

    #[test]
    fn parses_single_string_artist_fallback() {
        let mut map = HashMap::new();
        map.insert(
            "xesam:artist".to_string(),
            OwnedValue::try_from(Value::from("Solo Artist")).unwrap(),
        );
        assert_eq!(get_artist(&map).as_deref(), Some("Solo Artist"));
    }
}
