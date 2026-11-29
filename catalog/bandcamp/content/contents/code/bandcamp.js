/*
 * Copyright (C) 2012-2015 Thierry Göckel <thierry@strayrayday.lu>
 * Copyright (C) 2012 Leo Franchi <lfranchi@kde.org>
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU Affero General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU Affero General Public License for more details.
 *
 * You should have received a copy of the GNU Affero General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 *
 * NOTICE: This resolver and its intent, is for demonstrational purposes only
 **/

function bandcampLink(input) {
    try {
        var url = new URL(input);
        if (!/^https?:$/.test(url.protocol) || url.port || url.username || url.password ||
            !/^[a-z0-9-]+\.bandcamp\.com$/i.test(url.hostname)) {
            return null;
        }
        var release = /^\/(album|track)\/([a-z0-9-]+)\/?$/i.exec(url.pathname);
        if (!release) {
            return null;
        }
        return {
            url: "https://" + url.hostname + "/" + release[1] + "/" + release[2],
            isAlbum: release[1] === "album"
        };
    } catch (error) {
        return null;
    }
}

function bandcampTrack(recording, artist, album) {
    var link = bandcampLink(recording["@id"]);
    return {
        artist: recording.byArtist && recording.byArtist.name || artist,
        album: album,
        track: recording.name,
        hint: link && !link.isAlbum ? "bandcamp://track/" + link.url.slice("https://".length)
            .replace(".bandcamp.com/track/", "/") : ""
    };
}

function bandcampHint(hint) {
    var match = /^bandcamp:\/\/track\/([a-z0-9-]+)\/([a-z0-9-]+)$/i.exec(hint || "");
    return match ? bandcampLink("https://" + match[1] + ".bandcamp.com/track/" + match[2]) : null;
}

function bandcampPublicStream(html) {
    var attribute = /\bdata-tralbum="([^"]+)"/i.exec(html);
    if (!attribute) {
        return null;
    }
    var entities = {amp: "&", quot: '"', apos: "'", lt: "<", gt: ">"};
    try {
        var json = attribute[1].replace(/&(#x[\da-f]+|#\d+|amp|quot|apos|lt|gt);/gi, function (entity, key) {
            if (key.charAt(0) !== "#") {
                return entities[key.toLowerCase()];
            }
            return String.fromCodePoint(key.charAt(1).toLowerCase() === "x"
                ? parseInt(key.slice(2), 16) : parseInt(key.slice(1), 10));
        });
        var data = JSON.parse(json);
        var track = data.trackinfo && data.trackinfo.length === 1 && data.trackinfo[0];
        var url = track && track.streaming === 1 && track.file && track.file["mp3-128"];
        return /^https:\/\/[a-z0-9-]+\.bcbits\.com\//i.test(url || "") ?
            {url: url, duration: Math.round(track.duration || 0)} : null;
    } catch (error) {
        return null;
    }
}

function bandcampPage(link) {
    return Tomahawk.get(link.url, {rawResponse: true}).then(function (response) {
        return response.responseText;
    }, function () {
        return "";
    });
}

function bandcampMetadata(html, link) {
    var scripts = /<script\b[^>]*\btype\s*=\s*["']application\/ld\+json["'][^>]*>([\s\S]*?)<\/script\s*>/gi;
    var block;
    while ((block = scripts.exec(html))) {
        var data;
        try {
            data = JSON.parse(block[1]);
        } catch (error) {
            continue;
        }
        var expectedType = link.isAlbum ? "MusicAlbum" : "MusicRecording";
        var artist = data && data.byArtist && data.byArtist.name;
        if (!data || data["@type"] !== expectedType || !artist || !data.name) {
            continue;
        }
        if (!link.isAlbum) {
            var track = bandcampTrack(data, artist, data.inAlbum && data.inAlbum.name);
            track.type = Tomahawk.UrlType.Track;
            return track;
        }
        var entries = data.track && data.track.itemListElement;
        var tracks = Array.isArray(entries) ? entries.filter(function (entry) {
            return entry && entry.item && entry.item.name;
        }).map(function (entry) {
            return bandcampTrack(entry.item, artist, data.name);
        }) : [];
        if (tracks.length) {
            var canonical = bandcampLink(data["@id"]);
            return {
                type: Tomahawk.UrlType.Playlist,
                guid: "bandcamp-album-" + (canonical && canonical.isAlbum ? canonical.url : link.url),
                title: data.name,
                creator: artist,
                tracks: tracks
            };
        }
    }
    return {};
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: {name: "Bandcamp", icon: "bandcamp-icon.png", weight: 60, timeout: 12},

    init: function () {
        Tomahawk.nativeReportCapabilities(TomahawkResolverCapability.UrlLookup);
    },

    canParseUrl: function (params) {
        var link = bandcampLink(params.url);
        return !!link && (params.type === Tomahawk.UrlType.Any ||
            params.type === (link.isAlbum ? Tomahawk.UrlType.Playlist : Tomahawk.UrlType.Track));
    },

    resolve: function (params) {
        var link = bandcampHint(params.hint);
        if (!link) {
            return [];
        }
        return bandcampPage(link).then(function (page) {
            var stream = bandcampPublicStream(page);
            var track = bandcampMetadata(page, link);
            if (!stream || !track.track || !track.artist) {
                return [];
            }
            track.url = params.hint;
            track.duration = stream.duration;
            track.extension = "mp3";
            return [track];
        });
    },

    getStreamUrl: function (params) {
        var link = bandcampHint(params.url);
        return link ? bandcampPage(link).then(function (page) {
            var stream = bandcampPublicStream(page);
            return stream ? {url: stream.url} : {};
        }) : {};
    },

    lookupUrl: function (params) {
        var link = bandcampLink(params.url);
        if (!link) {
            return {};
        }
        return bandcampPage(link).then(function (page) {
            return bandcampMetadata(page, link);
        });
    }
});
