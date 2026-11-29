/* http://music.163.com resolver for Tomahawk.
 *
 * Written in 2015 by Anton Romanov
 * Licensed under the Eiffel Forum License 2.
 *
 */

function neteaseLink(input) {
    try {
        var url = new URL(input);
        if (!/^https?:$/.test(url.protocol) || url.port || url.username || url.password ||
            !/^(?:y\.)?music\.163\.com$/.test(url.hostname)) {
            return null;
        }
        var fragment = url.hash.slice(1);
        if (fragment.charAt(0) === "/") {
            url = new URL(fragment, url.origin);
            if (!/^(?:y\.)?music\.163\.com$/.test(url.hostname)) {
                return null;
            }
        }
        var path = /^\/(?:m\/)?(song|playlist)\/?$/.exec(url.pathname);
        var id = url.searchParams.get("id");
        return path && /^\d+$/.test(id || "") ? {kind: path[1], id: id} : null;
    } catch (error) {
        return null;
    }
}

function neteaseTrack(song) {
    var artists = song.artists || song.ar;
    var album = song.album || song.al;
    var artist = Array.isArray(artists) ? artists.filter(function (entry) {
        return entry && entry.name;
    }).map(function (entry) {
        return entry.name;
    }).join(", ") : "";
    return song.name && artist ? {
        type: Tomahawk.UrlType.Track,
        artist: artist,
        track: song.name,
        album: album && album.name,
        hint: neteaseTrackId(song.id) ? "netease://track/" + song.id : ""
    } : null;
}

function neteaseTrackId(id) {
    return /^\d+$/.test(String(id));
}

function neteaseStream(id) {
    var options = {method: "HEAD", rawResponse: true, followRedirects: false};
    return Tomahawk.get("https://music.163.com/song/media/outer/url?id=" + id + ".mp3", options)
        .then(function () {
            return null;
        }, function (response) {
            var location = response.status >= 300 && response.status < 400 &&
                response.getResponseHeader("location");
            if (!/^https?:\/\/[a-z0-9-]+\.music\.126\.net\/[^\s]+$/i.test(location || "")) {
                return null;
            }
            var url = location.replace(/^http:/i, "https:");
            return Tomahawk.get(url, {method: "HEAD", rawResponse: true, followRedirects: false})
                .then(function (reply) {
                    return /^audio\//i.test(reply.getResponseHeader("content-type") || "") ? url : null;
                }, function () {
                    return null;
                });
        });
}

function neteasePlayableTracks(songs, matches) {
    var candidates = (Array.isArray(songs) ? songs : []).filter(function (song) {
        return song && neteaseTrackId(song.id) && (song.fee == null || song.fee === 0);
    }).map(function (song) {
        var track = neteaseTrack(song);
        if (!track || !matches(track)) {
            return null;
        }
        track.url = track.hint;
        track.duration = Math.round((song.duration || song.dt || 0) / 1000);
        track.extension = "mp3";
        return {id: song.id, track: track};
    }).filter(Boolean).slice(0, 6);
    return Promise.all(candidates.map(function (candidate) {
        return neteaseStream(candidate.id).then(function (url) {
            return url ? candidate.track : null;
        });
    })).then(function (tracks) {
        return tracks.filter(Boolean);
    });
}

function neteaseSearch(query, matches) {
    if (!query || !query.trim()) {
        return [];
    }
    return Tomahawk.get("https://music.163.com/api/search/get", {
        dataType: "json", data: {s: query.trim(), type: 1, limit: 12}
    }).then(function (data) {
        return neteasePlayableTracks(data.result && data.result.songs, matches);
    }, function () {
        return [];
    });
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: {name: "NetEase", icon: "../images/logo.png", weight: 50, timeout: 15},

    init: function () {
        Tomahawk.nativeReportCapabilities(TomahawkResolverCapability.UrlLookup);
    },

    canParseUrl: function (params) {
        var link = neteaseLink(params.url);
        return !!link && (params.type === Tomahawk.UrlType.Any ||
            params.type === (link.kind === "song" ? Tomahawk.UrlType.Track : Tomahawk.UrlType.Playlist));
    },

    search: function (params) {
        return neteaseSearch(params.query, function () { return true; });
    },

    resolve: function (params) {
        if (!params.artist || !params.track) {
            return [];
        }
        var matches = function (track) {
            return track.artist.toLowerCase().trim() === params.artist.toLowerCase().trim() &&
                track.track.toLowerCase().trim() === params.track.toLowerCase().trim();
        };
        var hint = /^netease:\/\/track\/(\d+)$/.exec(params.hint || "");
        if (hint) {
            return Tomahawk.get("https://music.163.com/api/song/detail", {
                dataType: "json", data: {ids: "[" + hint[1] + "]"}
            }).then(function (data) {
                return neteasePlayableTracks(data.songs, matches);
            }, function () {
                return [];
            });
        }
        return neteaseSearch(params.track + " " + params.artist, matches);
    },

    getStreamUrl: function (params) {
        var track = /^netease:\/\/track\/(\d+)$/.exec(params.url || "");
        return track ? neteaseStream(track[1]).then(function (url) { return {url: url}; }) : {};
    },

    lookupUrl: function (params) {
        var link = neteaseLink(params.url);
        if (!link) {
            return {};
        }
        var song = link.kind === "song";
        var endpoint = song ? "song/detail" : "playlist/detail";
        return Tomahawk.get("https://music.163.com/api/" + endpoint, {
            dataType: "json", data: song ? {ids: "[" + link.id + "]"} : {id: link.id}
        }).then(function (data) {
            if (data.code !== 200) {
                return {};
            }
            if (song) {
                return data.songs && data.songs[0] ? neteaseTrack(data.songs[0]) || {} : {};
            }
            var playlist = data.result;
            var entries = playlist && playlist.tracks;
            var tracks = Array.isArray(entries) ? entries.filter(Boolean).map(neteaseTrack).filter(Boolean) : [];
            return playlist && playlist.name && tracks.length ? {
                type: Tomahawk.UrlType.Playlist,
                guid: "netease-playlist-" + link.id,
                title: playlist.name,
                creator: playlist.creator && playlist.creator.nickname,
                tracks: tracks
            } : {};
        }, function () {
            return {};
        });
    }
});
