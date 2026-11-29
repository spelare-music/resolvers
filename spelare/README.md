# Spelare provider snapshot

The TIDAL, Spotify and YouTube Music providers, their shared types and
authentication modules, and the BotGuard and youtui sources come from
Spelare commit `f8a8641`. This snapshot contains the three resolver
providers and their supporting code.

Tomahawk plays the audio through VLC. TIDAL hands VLC a stream URL. The
YouTube Music helper fetches bounded byte ranges from the CDN and exposes
a seekable loopback stream to VLC. Spotify uses Spelare’s librespot session
to decode audio and
feeds PCM to VLC through the bridge’s loopback WAV stream. The Spotify
provider uses that sink in place of Spelare’s Rodio output and visualizer.
On Linux, BotGuard runs its WebKitGTK view on the GTK event loop.
