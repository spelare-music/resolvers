/* === This file is part of Tomahawk Player - <http://tomahawk-player.org> ===
 *
 *   Copyright 2011, lasconic <lasconic@gmail.com>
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

var JamendoResolver = Tomahawk.extend(Tomahawk.Resolver, {

    apiVersion: 0.9,

    settings: {
        name: 'Jamendo',
        icon: 'jamendo-icon.png',
        weight: 75,
        timeout: 5
    },

    _baseUrl: "https://api.jamendo.com/v3.0/tracks/",

    _clientId: "f52d7f12",

    _convertTracks: function (results) {
        var tracks = [];
        for (var i = 0; i < results.length; i++) {
            var result = results[i];
            if (!result.audio || !result.name || !result.artist_name) {
                continue;
            }
            tracks.push({
                artist: result.artist_name,
                album: result.album_name,
                track: result.name,
                source: this.settings.name,
                url: result.audio,
                duration: result.duration
            });
        }
        return tracks;
    },

    _searchRequest: function (query, limit) {
        var that = this;
        if (!query || !query.trim()) {
            return [];
        }
        var options = {
            client_id: this._clientId,
            format: "json",
            audioformat: "mp32",
            type: "single albumtrack",
            limit: limit
        };
        function request(baseUrl, filter) {
            return Tomahawk.get(baseUrl, {dataType: "json", data: Object.assign({}, options, filter)});
        }
        function tracksFrom(response) {
            return that._convertTracks(response && Array.isArray(response.results) ? response.results : []);
        }

        return request(this._baseUrl, {search: query}).then(function (response) {
            var tracks = tracksFrom(response);
            if (tracks.length || !response || !response.headers || response.headers.code !== 0) {
                return tracks;
            }
            return request(that._baseUrl, {namesearch: query}).then(tracksFrom);
        });
    },

    resolve: function (params) {
        var artist = params.artist;
        var album = params.album;
        var track = params.track;

        return this._searchRequest(artist + " " + track, 5);
    },

    search: function (params) {
        var query = params.query;

        return this._searchRequest(query, 20);
    }
});

Tomahawk.resolver.instance = JamendoResolver;
