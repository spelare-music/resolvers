/*
 *   Copyright 2013,      Uwe L. Korn <uwelk@xhochy.com>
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

var deezerUrlTypes = {
    album: Tomahawk.UrlType.Album,
    artist: Tomahawk.UrlType.Artist,
    playlist: Tomahawk.UrlType.Playlist,
    track: Tomahawk.UrlType.Track
};

function deezerLink(url) {
    return /^https?:\/\/(?:www\.)?deezer\.com\/(?:[a-z]{2}\/)?(album|artist|playlist|track)\/(\d+)\/?(?:[?#].*)?$/i.exec(url);
}

function deezerTrack(track) {
    return {
        type: Tomahawk.UrlType.Track,
        track: track.title,
        artist: track.artist && track.artist.name,
        album: track.album && track.album.title
    };
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: { name: "Deezer Metadata", icon: "deezer-metadata.png", weight: 0, timeout: 15 },

    init: function () {
        Tomahawk.nativeReportCapabilities(TomahawkResolverCapability.UrlLookup);
    },

    resolve: function () { return []; },
    search: function () { return []; },

    canParseUrl: function (params) {
        var link = deezerLink(params.url);
        return !!link && (params.type === Tomahawk.UrlType.Any ||
            params.type === deezerUrlTypes[link[1].toLowerCase()]);
    },

    lookupUrl: function (params) {
        var link = deezerLink(params.url);
        if (!link) {
            return {};
        }
        var kind = link[1].toLowerCase();
        return Tomahawk.get("https://api.deezer.com/" + kind + "/" + link[2]).then(function (data) {
            if (!data || data.error) {
                return {};
            }
            if (kind === "track") {
                return deezerTrack(data);
            }
            if (kind === "album") {
                return {type: deezerUrlTypes.album, name: data.title, artist: data.artist && data.artist.name};
            }
            if (kind === "artist" && data.name) {
                return {type: deezerUrlTypes.artist, name: data.name};
            }
            if (kind === "playlist" && data.tracks && Array.isArray(data.tracks.data)) {
                return {
                    type: deezerUrlTypes.playlist,
                    title: data.title,
                    guid: "deezer-playlist-" + link[2],
                    creator: data.creator && data.creator.name,
                    tracks: data.tracks.data.map(deezerTrack)
                };
            }
            return {};
        });
    }
});
