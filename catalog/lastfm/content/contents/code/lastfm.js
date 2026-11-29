/* === This file is part of Tomahawk Player - <http://tomahawk-player.org> ===
 *
 *   Copyright 2011-2015, Thierry Göckel <thierry@strayrayday.lu>
 *   Copyright 2017, Enno Gottschalk <mrmaffen@googlemail.com>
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

function lastfmLink(url) {
    var match = /^https?:\/\/(?:www\.)?last\.fm\/(?:[a-z]{2}\/)?music\/([^/?#]+)(?:\/(?:(_\/)?([^/?#]+)))?\/?(?:[?#].*)?$/i.exec(url);
    if (!match) {
        return {};
    }
    try {
        var artist = decodeURIComponent(match[1].replace(/\+/g, " ")).trim();
        var title = match[3] && decodeURIComponent(match[3].replace(/\+/g, " ")).trim();
        if (!artist || (match[3] && !title)) {
            return {};
        }
        if (match[2]) {
            return {type: Tomahawk.UrlType.Track, artist: artist, track: title};
        }
        if (title) {
            if (title.charAt(0) === "+") {
                return {};
            }
            return {type: Tomahawk.UrlType.Album, artist: artist, name: title};
        }
        return {type: Tomahawk.UrlType.Artist, name: artist};
    } catch (error) {
        return {};
    }
}

Tomahawk.resolver.instance = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,
    settings: {name: "Last.fm Metadata", icon: "lastfm-icon.svg", weight: 0, timeout: 5},

    init: function () {
        Tomahawk.nativeReportCapabilities(TomahawkResolverCapability.UrlLookup);
    },

    canParseUrl: function (params) {
        var result = lastfmLink(params.url);
        return !!result.type && (params.type === Tomahawk.UrlType.Any || params.type === result.type);
    },

    lookupUrl: function (params) {
        return lastfmLink(params.url);
    }
});
