#!/usr/bin/env python3
"""Build installable Tomahawk resolver bundles without external tools."""

import argparse
import json
from pathlib import Path
import platform
import shutil
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

HERE = Path(__file__).resolve().parent
SCRIPT_RESOLVERS = ("ampache", "subsonic", "beets", "jamendo", "deezer-metadata", "lastfm", "youtube-metadata", "bandcamp", "netease", "deezer")


def entry(name):
    archive_entry = ZipInfo(name)
    archive_entry.compress_type = ZIP_DEFLATED
    return archive_entry


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--version", help="override the version in managed bundle manifests")
    parser.add_argument("--provider-helper", type=Path, required=True)
    parser.add_argument("--botguard-helper", type=Path, required=True)
    parser.add_argument("--target", help="OS and CPU of the helper binaries")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    adapter = (HERE / "resolver.js").read_text()
    system = platform.system().lower()
    machine = platform.machine().lower()
    machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(machine, machine)
    target = args.target or f"{system}-{machine}"
    suffix = ".exe" if target.startswith("windows-") else ""
    companion = "spelare-botguard-helper" + suffix
    services = (
        ("tidal", 17982, "TIDAL", "pkce", "3.5.9"),
        ("spotify", 17983, "Spotify (librespot)", "browser", "3.6.10"),
        ("soundcloud", 17985, "SoundCloud", "none", "2.4.6"),
        ("youtube-music", 17984, "YouTube Music", "cookie", "2.5.10"),
    )
    playlist_patterns = {
        "tidal": r"^https?://(?:(?:www|listen)\.)?tidal\.com/(?:browse/)?playlist/([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})/?(?:[?#].*)?$",
        "spotify": r"^(?:spotify:playlist:|https?://open\.spotify\.com/(?:intl-[a-z-]+/)?playlist/)([a-z0-9]{22})/?(?:[?#].*)?$",
    }
    for service, port, name, login, version in services:
        helper_path = f"helpers/{service}{suffix}"
        helper_manifest = {"path": helper_path, "kind": "native", "target": target, "login": login}
        if service == "youtube-music":
            helper_manifest["companion"] = companion
        script = "contents/code/resolver.js"
        metadata = {
            "name": name,
            "pluginName": service if service == "soundcloud" else service + "-local",
            "author": "Tomahawk contributors",
            "version": args.version or version,
            "description": f"Search and play {name} through the local {name} resolver service.",
            "type": "resolver/javascript",
            "manifest": {
                "main": script,
                "helper": helper_manifest,
            },
        }
        if service in playlist_patterns:
            metadata["manifest"]["playlistUrlPattern"] = playlist_patterns[service]
        icon = HERE / "icons" / f"{service}.svg"
        if icon.is_file():
            metadata["manifest"]["icon"] = "contents/code/resolver-icon.svg"
        with ZipFile(args.output / f"{service}.axe", "w") as bundle:
            if icon.is_file():
                bundle.writestr(entry("content/contents/code/resolver-icon.svg"), icon.read_bytes())
            bundle.writestr(entry("content/metadata.json"), json.dumps(metadata))
            with args.provider_helper.open("rb") as source, bundle.open(entry("content/" + helper_path), "w") as output:
                shutil.copyfileobj(source, output)
            if service == "youtube-music":
                with args.botguard_helper.open("rb") as source, bundle.open(entry(f"content/helpers/{companion}"), "w") as output:
                    shutil.copyfileobj(source, output)
            bundle.writestr(
                entry("content/" + script),
                adapter + f"\nTomahawk.resolver.instance = serviceResolver({json.dumps(service)}, "
                f"{port}, {json.dumps(name)}, {json.dumps(playlist_patterns.get(service))});\n",
            )
    for name in SCRIPT_RESOLVERS:
        source = HERE / "catalog" / name
        with ZipFile(args.output / f"{name}.axe", "w") as bundle:
            for file in sorted((source / "content").rglob("*")):
                if file.is_file():
                    with file.open("rb") as payload, bundle.open(
                        entry(file.relative_to(source).as_posix()), "w"
                    ) as output:
                        shutil.copyfileobj(payload, output)


if __name__ == "__main__":
    main()
