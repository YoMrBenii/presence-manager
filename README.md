# Presence Manager

A Mac app for saving Discord rich presence profiles and switching between them.

## Get the app

Download the DMG from the repository's Releases page, open it and drag the app into Applications. It runs on Apple Silicon and Intel Macs with macOS 11 or newer.

The app is not signed with an Apple developer account, so macOS blocks it the first time. Try to open it once, then go to System Settings, Privacy & Security and choose **Open Anyway**.

## Build it

Every push builds the app on a Mac, runs the tests and tries the app with a stand-in for Discord (`scripts/check-mac.py`). To publish a new version, change `version` in `Cargo.toml`, build once so `Cargo.lock` follows, and push a tag with the same number, such as `v1.0.1`.

To build it on a Mac yourself, install [Rust](https://rustup.rs) and run `bash scripts/bundle-mac.sh`.

## Use it

1. Create an application in the [Developer Portal](https://discord.com/developers/applications). Its name is what people see, unless the profile sets another one.
2. Copy its Application ID into a profile and fill in the rest.
3. With the Discord desktop app open, press **Set presence**.

Images can be a link, or the name of an image uploaded to the application under Rich Presence, Art Assets.

The presence stays for as long as the app runs. Closing the window while a presence is set keeps it running in the Dock, quitting with Cmd Q ends it.

| Shortcut | |
| --- | --- |
| Cmd Enter | Set or update the presence |
| Cmd . | Stop |
| Cmd N | New profile |
| Cmd D | Duplicate |
| Cmd W | Minimize |

If nothing shows up, check that sharing your activity is on in Discord's Activity Privacy settings.

Profiles are saved in `~/Library/Application Support/Presence Manager/profiles.json`.
