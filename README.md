# Spelare resolvers

This checkout packages Spotify, TIDAL, YouTube Music, Ampache, Subsonic, beets, Jamendo,
Last.fm Metadata, Deezer Metadata and Previews, Bandcamp, NetEase, SoundCloud,
and YouTube Metadata. The [catalog snapshot](catalog) comes from
[tomahawk-player/tomahawk-resolvers](https://github.com/tomahawk-player/tomahawk-resolvers)
at commit `7f827bbe410ccfdb0446f7d6a91acc2199c9cc8d`. See the
[catalog audit](CATALOG.md) for the status of the upstream plug-ins.

## Install and update

Open **Settings → Plug-Ins → Install Plug-In…** and select each `.axe` bundle.
Use the same action to update plug-ins. Spelare checks each replacement before
installing it. Sign-in data and the enabled setting survive updates.

The Spotify, TIDAL, and YouTube Music bundles use the provider code from the
local Spelare project snapshot at commit `f8a8641`. Tomahawk starts each
provider helper when its plug-in is enabled. It stops the helper when the
plug-in is disabled, removed, or replaced.

## Build

Clone this repository as `tomahawk-resolvers` inside the
[Spelare player checkout](https://github.com/spelare-music/player).

CMake builds and installs the bundles with Tomahawk. To rebuild the bundles
after configuring the project, run:

```sh
cmake --build build --target resolver-bundles
```

Building requires Python 3.10 or newer and a current Rust toolchain. On Linux,
install OpenSSL and WebKitGTK 4.1 development packages. BotGuard uses WKWebView
on macOS and the WebView2 runtime on Windows.

Build just BotGuard with `cmake --build build --target resolver-botguard-helper`.
Cargo reuses release dependencies in the CMake build directory's `cargo-target`
directory. Set `TOMAHAWK_RESOLVER_CARGO_TARGET_DIR` to an absolute path to reuse
that directory across build trees on the same platform and toolchain. CMake takes
its default from `CARGO_TARGET_DIR` when the environment variable is set.

Set `TOMAHAWK_PROVIDER_HELPER` and `TOMAHAWK_BOTGUARD_HELPER` to package
prebuilt binaries. Cross-builds also require `TOMAHAWK_RESOLVER_TARGET`,
such as `windows-x86_64` or
`darwin-arm64`. Build separate macOS bundle sets for Apple Silicon and Intel.

## TIDAL

Install and enable `tidal.axe`. Open the plug-in settings and choose
**Open sign-in page**. When TIDAL finishes redirecting, paste the final URL
into the plug-in settings and choose **Finish sign-in**. Playback uses
Spelare’s TIDAL stream selection, with direct audio URLs and DASH handed to VLC.
Open a track link to resolve the recording or a playlist link to import it.

## Spotify

Install and enable `spotify.axe`. Choose **Sign in** in the plug-in settings
and complete Spotify’s browser sign-in. Playback requires Spotify Premium.
After approving access, return to Spelare and wait for **Signed in and ready**.
The helper uses Spelare’s OAuth and librespot session and passes decoded
PCM to Tomahawk’s VLC player over loopback. Spotify track, album, artist, and playlist
links use Spelare’s catalog provider.

## YouTube Music

Install and enable `youtube-music.axe`. In the plug-in settings, paste the
Cookie header from an authenticated `music.youtube.com` request. The
bundled Spelare BotGuard helper mints the player and streaming PO tokens
during playback. VLC plays the resolved stream. You can also enter a manual PO token in the
same settings. On Linux, run the player in a desktop session with WebKitGTK
available so the helper can start its web view.

The three providers save sign-in data under
`${XDG_CONFIG_HOME:-$HOME/.config}/tomahawk-resolvers/spelare` on Linux and
macOS, or the corresponding application data directory on Windows.

Spotify's search follows the Web API retry interval when the OAuth client
is rate-limited. To use your own registered Spotify app, enter its public
client ID in the Spotify plug-in settings or launch Tomahawk with it in
`SPELARE_SPOTIFY_CLIENT_ID`. Register `http://127.0.0.1:8888/login` as the
redirect URI and sign in. Each custom client keeps its own sign-in cache.

## SoundCloud

Install or update `soundcloud.axe` to search public tracks and open public
track links. The resolver uses Spelare’s SoundCloud provider and lets VLC
play full progressive or HLS streams. It skips preview-only tracks.

## Other packaged resolvers

| Plug-in | Setup |
| --- | --- |
| Ampache | Enter an Ampache server URL and an API key or a username and password. The server must expose Ampache's JSON API. |
| Subsonic / Navidrome | Install `subsonic.axe` and enter your server URL, including its port if required, plus your username and password. |
| beets | Enable the beets web plug-in and enter its server URL. Local library indexing and playback were verified. |
| Jamendo | Enable the resolver to search and stream the public catalog. |
| Deezer Metadata | Enable the resolver to open Deezer track, artist, album, and playlist links. |
| Last.fm | Enable the resolver to open Last.fm artist, album, and track links. |
| YouTube Metadata | Enable the resolver to look up public music-video links with identifiable artist and track metadata. |
| Bandcamp | Open public track links or import an album as a playlist. Tracks with a public stream play in Tomahawk. |
| Deezer Previews | Enable for public audio previews of up to 30 seconds in text search. |
| NetEase | Search and play publicly streamable tracks, open song links, or import public playlists. |

## ListenBrainz Now Playing

In **Settings → Plug-Ins**, configure ListenBrainz with your user token and
enable the account. Spelare sends a temporary Now Playing update when a
public listening session starts a track. It records a permanent listen after
half the track or four minutes of playback, whichever comes first. For
tracks with an unknown duration, it waits four minutes. Updates include the
artist, title, and available album, track, and source metadata. Private
listening modes suppress submissions. [ListenBrainz user token](https://listenbrainz.org/settings/)

## Playlist sync

The player stores playlist links, watches local edits, and schedules sync.
TIDAL's bundle handles playlist requests through its provider helper.
ListenBrainz is built into the player from the native account implementation in
`listenbrainz/`, so playlist sync uses the same token as listens and loves.
Managed resolver bundles can declare a `playlistUrlPattern` in the manifest.
Its first capture group supplies the playlist ID to the resolver's sync method.
