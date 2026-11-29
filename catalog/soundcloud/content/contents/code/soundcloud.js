/* === This file is part of Tomahawk Player - <http://tomahawk-player.org> ===
 *
 *   Copyright 2012, Thierry Göckel <thierry@strayrayday.lu>
 *   Copyright 2013, Uwe L. Korn <uwelk@xhochy.com>
 *   Copyright 2015, Enno Gottschalk <mrmaffen@googlemail.com>
 *
 *   Tomahawk is free software: you can redistribute it and/or modify
 *   it under the terms of the GNU Lesser General Public License as
 *   published by the Free Software Foundation, version 3.
 *
 *   Tomahawk is distributed in the hope that it will be useful, but
 *   WITHOUT ANY WARRANTY; without even the implied warranty of
 *   MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
 *   Lesser General Public License for more details.
 *
 *   You should have received a copy of the GNU Lesser General Public License
 *   along with this program. If not, see <http://www.gnu.org/licenses/>.
 */

function soundcloudTrackUrl(input) {
    try {
        var url = new URL(input);
        if (!/^https?:$/.test(url.protocol) || url.port || url.username || url.password ||
            !/^(?:www\.|m\.)?soundcloud\.com$/.test(url.hostname)) {
            return null;
        }
        var path = /^\/([a-z0-9_-]+)\/([a-z0-9_-]+)\/?$/i.exec(url.pathname);
        if (!path || /^(?:likes|reposts|sets|tracks|albums|popular-tracks|followers|following)$/i.test(path[2])) {
            return null;
        }
        return "https://soundcloud.com/" + path[1] + "/" + path[2];
    } catch (error) {
        return null;
    }
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: {name: "SoundCloud Metadata", icon: "soundcloud-icon.png", weight: 0, timeout: 10},

    init: function () {
        Tomahawk.nativeReportCapabilities(TomahawkResolverCapability.UrlLookup);
    },

    canParseUrl: function (params) {
        return (params.type === Tomahawk.UrlType.Any || params.type === Tomahawk.UrlType.Track) &&
            !!soundcloudTrackUrl(params.url);
    },

    lookupUrl: function (params) {
        var url = soundcloudTrackUrl(params.url);
        if (!url) {
            return {};
        }
        return Tomahawk.get("https://soundcloud.com/oembed", {
            dataType: "json", data: {format: "json", url: url}
        }).then(function (data) {
            var artist = typeof data.author_name === "string" ? data.author_name.trim() : "";
            var track = typeof data.title === "string" ? data.title.trim() : "";
            var suffix = " by " + artist;
            if (artist && track.endsWith(suffix)) {
                track = track.slice(0, -suffix.length).trim();
            }
            return artist && track ? {type: Tomahawk.UrlType.Track, artist: artist, track: track} : {};
        }, function () {
            return {};
        });
    }
});
