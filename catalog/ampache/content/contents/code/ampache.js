/* === This file is part of Tomahawk Player - <http://tomahawk-player.org> ===
 *
 *   Copyright 2011, Dominik Schmidt <domme@tomahawk-player.org>
 *   Copyright 2011, Leo Franchi <lfranchi@kde.org>
 *   Copyright 2013, Teo Mrnjavac <teo@kde.org>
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

var AmpacheResolver = Tomahawk.extend(Tomahawk.Resolver, {
    apiVersion: 0.9,

    settings: {
        name: "Ampache",
        icon: "ampache-icon.png",
        weight: 85,
        timeout: 10
    },

    getConfigUi: function () {
        return {
            widget: Tomahawk.readBase64("config.ui"),
            fields: [
                {name: "server", widget: "serverLineEdit", property: "text"},
                {name: "username", widget: "usernameLineEdit", property: "text"},
                {name: "password", widget: "passwordLineEdit", property: "text"},
                {name: "apiKey", widget: "apiKeyLineEdit", property: "text"}
            ],
            images: [{"ampache.png": Tomahawk.readBase64("ampache.png")}]
        };
    },

    _endpoint: function (config) {
        var server = (config.server || "").trim();
        if (!/^https?:\/\//i.test(server)) {
            server = "https://" + server;
        }
        var url = new URL(server);
        return url.origin + url.pathname.replace(/\/+$/, "") + "/server/json.server.php";
    },

    _request: function (config, action, params, token) {
        return Tomahawk.get(this._endpoint(config), {
            data: Object.assign({action: action}, params),
            dataType: "json",
            headers: {Authorization: "Bearer " + token}
        });
    },

    _handshake: function (config) {
        var params = {version: "8.0.0"};
        var token = config.apiKey;
        if (!token) {
            params.user = config.username;
            params.timestamp = Tomahawk.timestamp();
            token = Tomahawk.sha256(String(params.timestamp) + Tomahawk.sha256(config.password));
        }
        return this._request(config, "handshake", params, token);
    },

    testConfig: function (config) {
        var result = Tomahawk.ConfigTestResultType;
        return Promise.resolve().then(() => this._handshake(config)).then(function (session) {
            return session.auth ? result.Success : result.InvalidCredentials;
        }, function (error) {
            return error.status === 401 || error.status === 403
                ? result.InvalidCredentials : result.CommunicationError;
        });
    },

    _sessionFor: function (config) {
        if (!config.session || Date.parse(config.session.session_expire) <= Date.now()) {
            if (!config.login) {
                config.login = this._handshake(config).then(function (session) {
                    if (!session.auth) {
                        throw new Error("Ampache rejected the sign-in");
                    }
                    config.session = session;
                    return session;
                }).then(function (session) {
                    config.login = null;
                    return session;
                }, function (error) {
                    config.login = null;
                    throw error;
                });
            }
            return config.login;
        }
        return Promise.resolve(config.session);
    },

    _apiCall: function (config, action, params, retry = true) {
        return this._sessionFor(config).then(session => {
            const renewSession = () => {
                if (config.session === session) {
                    config.session = null;
                }
                return this._apiCall(config, action, params, false);
            };
            return this._request(config, action, params, session.auth).then(function (response) {
                if (!response.error) {
                    return response;
                }
                if (retry && [401, 4701].includes(Number(response.error.errorCode))) {
                    return renewSession();
                }
                throw new Error("Ampache request failed: " + action);
            }, function (error) {
                if (retry && error.status === 401) {
                    return renewSession();
                }
                throw error;
            });
        });
    },

    init: function () {
        return this._configure(this.getUserConfig(), false);
    },

    newConfigSaved: function (config) {
        return this._configure(config, true);
    },

    _configure: function (config, reset) {
        var current = config.server && (config.apiKey || (config.username && config.password))
            ? Object.assign({}, config) : null;
        this._config = current;
        var previous = this._collectionUpdate || Promise.resolve();
        this._collectionUpdate = previous.then(function () {
            if (reset) {
                Tomahawk.localStorage.removeItem("ampache_collection_signature");
                return ampacheCollection.wipe({id: ampacheCollection.settings.id});
            }
        }).then(() => {
            if (current && this._config === current) {
                return this._updateCollection(current);
            }
        }).catch(function () {
            Tomahawk.log("Ampache could not refresh its collection");
        });
        return this._collectionUpdate;
    },

    _updateCollection: function (config) {
        const id = ampacheCollection.settings.id;
        const storage = window.localStorage;
        return Promise.all([this._sessionFor(config), ampacheCollection.revision({id: id})])
            .then(([session, revision]) => {
                const signature = JSON.stringify([this._endpoint(config), session.username || config.username,
                    session.add, session.clean, session.update, session.songs]);
                if (storage.ampache_collection_signature === signature &&
                    String(storage.ampache_collection_revision) === String(revision)) {
                    return ampacheCollection.addTracks({id: id, tracks: []});
                }

                return this._fetchTracks(config, 0, []).then(tracks => {
                    if (this._config !== config) {
                        return;
                    }
                    return ampacheCollection.wipe({id: id}).then(function () {
                        return ampacheCollection.addTracks({id: id, tracks: tracks});
                    }).then(function (revision) {
                        storage.ampache_collection_revision = revision;
                        storage.ampache_collection_signature = signature;
                    });
                });
            }).then(() => {
                if (this._config === config) {
                    Tomahawk.PluginManager.registerPlugin("collection", ampacheCollection);
                }
            });
    },

    _fetchTracks: function (config, offset, tracks) {
        return this._apiCall(config, "songs", {offset: offset, limit: 250}).then(page => {
            const songs = page.song;
            for (const song of this._tracks(songs)) {
                tracks.push(song);
            }
            const next = offset + songs.length;
            if (songs.length && next < page.total_count && this._config === config) {
                return this._fetchTracks(config, next, tracks);
            }
            return tracks;
        });
    },

    _tracks: function (songs) {
        return songs.map(function (song) {
            return {
                artist: song.artist.name,
                album: song.album.name,
                albumArtist: song.albumartist ? song.albumartist.name : song.artist.name,
                track: song.title,
                albumpos: song.track,
                discnumber: song.disk,
                url: "ampache://track/" + song.id,
                duration: song.time,
                size: song.size,
                source: "Ampache"
            };
        });
    },

    getStreamUrl: function (params) {
        var match = /^ampache:\/\/track\/(\d+)$/.exec(params.url);
        if (!this._config || !match) {
            throw new Error("Invalid Ampache track");
        }
        return this._apiCall(this._config, "song", {filter: match[1]}).then(function (song) {
            if (!song.url) {
                throw new Error("Ampache did not return a stream URL");
            }
            return {url: song.url};
        });
    },

    resolve: function (params) {
        return this.search({query: [params.artist, params.track].filter(Boolean).join(" ")});
    },

    search: function (params) {
        if (!this._config || !params.query) {
            return [];
        }
        return this._apiCall(this._config, "search_songs", {filter: params.query, limit: 10})
            .then(page => this._tracks(page.song));
    }
});

Tomahawk.resolver.instance = AmpacheResolver;

var ampacheCollection = Tomahawk.extend(Tomahawk.Collection, {
    resolver: AmpacheResolver,
    settings: {
        id: "ampache",
        prettyname: "Ampache",
        iconfile: "contents/images/icon.png"
    }
});
