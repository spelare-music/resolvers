/*
* Copyright (C) 2014 Thierry Göckel <thierry@strayrayday.lu>
*
* This program is free software: you can redistribute it and/or modify
* it under the terms of the GNU Affero General Public License as published by
* the Free Software Foundation, either version 3 of the License, or
* (at your option) any later version.
*
* This program is distributed in the hope that it will be useful,
* but WITHOUT ANY WARRANTY; without even the implied warranty of
* MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
* GNU Affero General Public License for more details.
*
* You should have received a copy of the GNU Affero General Public License
* along with this program. If not, see <http://www.gnu.org/licenses/>.
*
**/

function youtubeVideoId(link) {
    try {
        var url = new URL(link);
        if (!/^https?:$/.test(url.protocol) || url.username || url.password || url.port) {
            return null;
        }
        var id;
        if (url.hostname === "youtu.be") {
            id = url.pathname.slice(1).replace(/\/$/, "");
        } else if (["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com"].includes(url.hostname)) {
            if (url.pathname === "/watch") {
                id = url.searchParams.get("v");
            } else {
                var match = /^\/(?:shorts|embed)\/([^/]+)\/?$/.exec(url.pathname);
                id = match && match[1];
            }
        }
        return typeof id === "string" && /^[\w-]{11}$/.test(id) ? id : null;
    } catch (error) {
        return null;
    }
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: {name: "YouTube Metadata", icon: "youtube-icon.png", weight: 0, timeout: 10},

    init: function () {
        Tomahawk.nativeReportCapabilities(TomahawkResolverCapability.UrlLookup);
    },

    canParseUrl: function (params) {
        return (params.type === Tomahawk.UrlType.Any || params.type === Tomahawk.UrlType.Track) &&
            !!youtubeVideoId(params.url);
    },

    lookupUrl: function (params) {
        var id = youtubeVideoId(params.url);
        if (!id) {
            return {};
        }
        return Tomahawk.get("https://www.youtube.com/oembed", {
            dataType: "json",
            data: {url: "https://www.youtube.com/watch?v=" + id, format: "json"}
        }).then(function (data) {
            var title = typeof data.title === "string" ? data.title.trim() : "";
            var topic = typeof data.author_name === "string" && /^(.+) - Topic$/.exec(data.author_name);
            if (topic && title) {
                return {type: Tomahawk.UrlType.Track, artist: topic[1], track: title};
            }
            var match = /^(.+?)\s+[-–—]\s+(.+)$/.exec(title);
            if (match) {
                var track = match[2].replace(/\s*[\[(]official (?:music )?(?:video|audio)[^\])]*[\])]\s*$/i, "").trim();
                return track ? {type: Tomahawk.UrlType.Track, artist: match[1].trim(), track: track} : {};
            }
            return {};
        }, function () {
            return {};
        });
    }
});
