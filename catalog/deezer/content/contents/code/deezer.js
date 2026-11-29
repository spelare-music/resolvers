/*
 *   Copyright 2013,      Uwe L. Korn <uwelk@xhochy.com>
 *   Copyright 2014,      Enno Gottschalk <mrmaffen@googlemail.com>
 *
 *   Permission is hereby granted, free of charge, to any person obtaining a copy
 *   of this software and associated documentation files (the "Software"), to deal
 *   in the Software without restriction, including without limitation the rights
 *   to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 *   copies of the Software, and to permit persons to whom the Software is
 *   furnished to do so, subject to the following conditions:
 *
 *   The above copyright notice and this permission notice shall be included in
 *   all copies or substantial portions of the Software.
 */

function deezerPreview(track) {
    if (!track || !track.title || !track.artist || !track.artist.name ||
        !/^https:\/\/[a-z0-9.-]+\.dzcdn\.net\//i.test(track.preview || "")) {
        return null;
    }
    return {
        artist: track.artist.name,
        track: track.title,
        album: track.album && track.album.title,
        url: track.preview,
        duration: Math.min(Number(track.duration) || 30, 30),
        extension: "mp3",
        source: "Deezer Previews"
    };
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: {name: "Deezer Previews", icon: "deezer.png", weight: 1, timeout: 10},

    search: function (params) {
        if (!params.query || !params.query.trim()) {
            return [];
        }
        return Tomahawk.get("https://api.deezer.com/search", {
            dataType: "json", data: {q: params.query.trim(), limit: 25}
        }).then(function (response) {
            return Array.isArray(response.data) ? response.data.map(deezerPreview).filter(Boolean) : [];
        }, function () {
            return [];
        });
    }

    // Previews are available from explicit search and are not candidates for normal playback resolution.
});
