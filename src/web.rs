//! Looks up application names and images for the preview.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use serde_json::Value;

use crate::profile::{Profile, valid_id};

pub struct App {
    pub name: String,
    pub icon: Option<String>,
    /// Name and link of every image uploaded to the application.
    pub assets: Vec<(String, String)>,
}

/// Everything found so far. `None` means it was looked up and does not exist.
#[derive(Default)]
pub struct Web {
    pub apps: HashMap<String, Option<App>>,
    pub images: HashMap<String, Option<TextureHandle>>,
    /// IDs and links that need no new lookup.
    pub requested: HashSet<String>,
}

/// Starts looking up whatever the profile needs that was not asked for yet.
pub fn request(profile: &Profile, web: &Arc<Mutex<Web>>, ctx: &Context) {
    let mut guard = web.lock().unwrap();
    let Web { apps, requested, .. } = &mut *guard;

    let id = profile.client_id.trim();
    if valid_id(id) && requested.insert(id.into()) {
        let (id, web, ctx) = (id.to_owned(), web.clone(), ctx.clone());
        std::thread::spawn(move || {
            match find_app(&id) {
                Ok(app) => _ = web.lock().unwrap().apps.insert(id, app),
                Err(()) => {
                    std::thread::sleep(Duration::from_secs(20));
                    web.lock().unwrap().requested.remove(&id);
                }
            }
            ctx.request_repaint();
        });
    }

    let app = apps.get(id).and_then(|a| a.as_ref());
    let mut urls = Vec::new();
    for image in [profile.large_image.trim(), profile.small_image.trim()] {
        match app.and_then(|a| a.assets.iter().find(|(name, _)| name == image)) {
            Some((_, url)) => urls.push(url.clone()),
            None if image.starts_with("https://") => urls.push(image.into()),
            None => {}
        }
    }
    urls.extend(app.and_then(|a| a.icon.clone()));
    for url in urls {
        if requested.insert(url.clone()) {
            let (web, ctx) = (web.clone(), ctx.clone());
            std::thread::spawn(move || {
                match get(&url) {
                    Ok(bytes) => {
                        let image = bytes.and_then(|b| decode(&b)).map(|image| {
                            ctx.load_texture(url.as_str(), image, TextureOptions::LINEAR)
                        });
                        web.lock().unwrap().images.insert(url, image);
                    }
                    Err(()) => {
                        std::thread::sleep(Duration::from_secs(20));
                        web.lock().unwrap().requested.remove(&url);
                    }
                }
                ctx.request_repaint();
            });
        }
    }
}

fn find_app(id: &str) -> Result<Option<App>, ()> {
    let api = "https://discord.com/api/v10";
    let cdn = "https://cdn.discordapp.com";
    let Some(app) = get(&format!("{api}/applications/{id}/rpc"))? else { return Ok(None) };
    let app: Value = serde_json::from_slice(&app).map_err(|_| ())?;
    let assets = get(&format!("{api}/oauth2/applications/{id}/assets"))?.unwrap_or_default();
    let assets: Vec<Value> = serde_json::from_slice(&assets).unwrap_or_default();
    Ok(Some(App {
        name: app["name"].as_str().unwrap_or("Unnamed").into(),
        icon: app["icon"].as_str().map(|i| format!("{cdn}/app-icons/{id}/{i}.png?size=256")),
        assets: assets
            .iter()
            .filter_map(|a| Some((a["name"].as_str()?, a["id"].as_str()?)))
            .map(|(name, a)| (name.into(), format!("{cdn}/app-assets/{id}/{a}.png?size=256")))
            .collect(),
    }))
}

/// `None` if there is nothing usable at the link, an error if trying again later may help.
fn get(url: &str) -> Result<Option<Vec<u8>>, ()> {
    use ureq::Error;
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    // Trust what the system trusts, on a Mac that is the Keychain.
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let request =
        ureq::get(url).config().tls_config(tls).timeout_global(Some(Duration::from_secs(15)));
    let body = request
        .build()
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(10 << 20).read_to_vec());
    match body {
        Ok(body) => Ok(Some(body)),
        Err(Error::StatusCode(408 | 429 | 500..)) => Err(()),
        Err(Error::StatusCode(_) | Error::BodyExceedsLimit(_) | Error::BadUri(_)) => Ok(None),
        Err(Error::Http(_) | Error::TooManyRedirects | Error::RedirectFailed) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Crops to a small square, since any link can be pasted and a huge image
/// would be more than the graphics card can hold.
fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(10_000);
    limits.max_image_height = Some(10_000);
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let side = image.width().min(image.height());
    let (x, y) = ((image.width() - side) / 2, (image.height() - side) / 2);
    let square = image
        .crop_imm(x, y, side, side)
        .resize_exact(256, 256, image::imageops::FilterType::Triangle)
        .to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([256, 256], &square))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_image_becomes_a_small_square() {
        for (width, height) in [(1, 1), (9000, 1), (1, 9000), (3000, 2000)] {
            let mut png = Vec::new();
            image::DynamicImage::new_rgb8(width, height)
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            assert_eq!(decode(&png).unwrap().resolution(), [256, 256]);
        }
    }

    #[test]
    fn unusable_images_are_refused() {
        let mut png = Vec::new();
        image::DynamicImage::new_luma8(20_000, 2)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(decode(&png).is_none());
        assert!(decode(&png[..40]).is_none());
        assert!(decode(b"<html></html>").is_none());
        assert!(decode(b"").is_none());
    }

    /// Needs internet, so it only runs with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn reaches_discord() {
        let image = get("https://cdn.discordapp.com/embed/avatars/0.png").unwrap().unwrap();
        assert!(decode(&image).is_some());
        assert!(find_app("100000000000000001").unwrap().is_none());
        assert!(!find_app("383226320970055681").unwrap().unwrap().assets.is_empty());
        assert!(get("https://does-not-exist.invalid/a.png").is_err());
        assert!(get("https://").unwrap().is_none());
    }
}
