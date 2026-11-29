# Resolver catalog audit

Reviewed on 2026-11-24 against upstream commit
`7f827bbe410ccfdb0446f7d6a91acc2199c9cc8d`. See the
[resolver guide](README.md) for the packaged bundles and setup.

## Verified service paths

| Integration | Verified |
| --- | --- |
| Ampache | API-key sign-in, paginated collection indexing, search, and audio from the [Ampache demo server](https://ampache.org/docs/clients/demo-server/). |
| Subsonic | Nested album discovery and a FLAC stream against Navidrome 0.64.2. |
| beets | Library indexing and a FLAC stream against beets 2.5.1 with its web plug-in. |
| Jamendo | Live catalog search and an audio response from a returned stream URL. |
| Deezer Metadata | Live track and playlist link lookups. Subscription audio requires a different resolver. |
| Apple charts | Top songs and albums from Apple's live US feeds via the built-in Charts plug-in. |
| SoundCloud Metadata | Public track title and uploader via oEmbed. [SoundCloud oEmbed](https://developers.soundcloud.com/docs/oembed) |
| NetEase | Public search, track lookup, playlist import, and playback of public streams. In Tomahawk, played a 134-second track and sought past 40 seconds without signing in. |
| Deezer Previews | Public search and a live MP3 response from a preview URL. Previews appear in text search and are excluded from normal track resolution. |
| Bandcamp | Public track lookup, a 50-track album import, and playback from public release pages. In Tomahawk, played a 212-second track and sought past 40 seconds without signing in. |
| Spotify and TIDAL | Packaged helper integration tested with local provider fixtures. Live account sign-in and playback remain unverified. |

## Removed integrations

- Beats Music, Google Play Music, Grooveshark, Rdio, Rdio Metadata, Ex.fm,
  and Dilandau depended on services that shut down or retired the APIs used by
  these resolvers. [Google Play Music retirement](https://blog.youtube/news-and-events/youtube-music-will-replace-google-play-music-end-2020/),
  [Ex.fm shutdown announcement](https://www.tumgik.com/exfm)
- The Rhapsody sign-in and search hosts no longer resolve. Rhapsody moved to
  Napster. The Official.fm search API host no longer resolves and its site
  redirects to a different domain. [Rhapsody rebrand announcement](https://app.crb.gov/document/download/24329)
- The former Spotify, Spotify Metadata, archived Spotify, and TIDAL plug-ins
  were superseded by the packaged resolvers. Apple charts now load in the
  built-in Charts view.
- The Hatchet plug-in was omitted when vendoring the catalog.

## Follow-up audit

Last.fm and YouTube Metadata are now packaged. Last.fm opens artist, album,
and track links by decoding the link locally. YouTube Metadata opens public,
embeddable music-video links when the title identifies the artist and song
or the channel is an artist Topic channel. Its lookup uses the public oEmbed
response. YouTube playlist import and audio playback require separate support.

Removed ten more catalog integrations:

- The configured 4shared XML search route and the Zv.fm search route both
  returned HTTP 404. The configured Myzuka and Zaycev.net hosts failed DNS.
- Kibergrad shipped without a script declared in its manifest and its search
  request timed out. Vibe3 requires browser DOM APIs at startup and the legacy
  endpoint failed TLS verification. The Muzebra host reported that its
  hosting account was disabled.
- Toma.hk now displays a parked domain. The Tomahawk Metadata bundle
  duplicated the application's native `tomahawk://` link handler.
- The old YouTube playback resolver's bundled Data API key request failed,
  and its audio implementation depended on an old player parser. YouTube
  Metadata covers public video lookup. [YouTube Data API](https://developers.google.com/youtube/data/reference/rest/v3/videos)

Bandcamp replaces the old API adapter. It reads public release page metadata
and plays tracks for which Bandcamp publishes an enabled public stream. The retired Bandcamp Mobile
resolver used an autocomplete route that now returns a “bad function” error.
Bandcamp's Subsonic endpoint responded to a public ping. Collection access
and playback still require fan credentials and a live account check.
[Bandcamp Subsonic announcement](https://blog.bandcamp.com/2026/07/16/discover-improvements-and-subsonic-implementation/)

## Integrations that still need more work

The NetEase resolver checks the public player route and returns only audio
it can reach over HTTPS. Tracks that have no public stream remain available
as metadata. The tested NetEase album endpoint returned a service error.
[NetEase public player route in Meting](https://github.com/metowolf/Meting/wiki/special-for-netease)

SoundCloud’s metadata resolver uses public oEmbed. Native SoundCloud audio
requires a registered application and an OAuth token. Deezer’s public search
returns short previews. Full subscription playback remains unverified.
[SoundCloud playback API](https://developers.soundcloud.com/docs/)

## Removed after the November 29 follow-up

- 8tracks appears inactive. Its legacy mixes endpoint returned a Cloudflare challenge during the audit.
- Amazon Music used a legacy web sign-in flow. The current developer API requires approved access.
- Omnify Metadata links redirect to a sign-in page, and ProstoPleer search returns HTML instead of JSON.
- Qobuz search rejects the bundled application ID.
- Synology Audio Station used obsolete Tomahawk scripting APIs.
- Jazz On Line required Python 2.7 and lacked a bundle manifest. A sample audio link failed over HTTP and HTTPS.
- The catalog's App Engine auth proxy had no callers. The Spotify helper handles callbacks on loopback.

## Unpackaged integrations

All of the manifest-based integrations below loaded in Qt 6.12.1. The public
checks used the endpoint or service from the resolver source, where possible.
An account or an approved application is needed to verify the authenticated
paths. These sources are excluded from the shipped bundle list.

| Integration | Current findings |
| --- | --- |
| VKontakte | The audio search endpoint responded with a VK API error. An authorized account and a client eligible for the audio API are needed. |

The JavaScript and stream-test examples loaded in Qt. They are developer
fixtures and remain outside the shipped bundle list.
