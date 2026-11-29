/* === This file is part of Tomahawk Player - <http://tomahawk-player.org> ===
 *
 *   Copyright 2012, mack-t <no_register_no_volatile@ymail.com>
 *   Copyright 2012, Peter Loron <peterl@standingwave.org>
 *   Copyright 2013, Teo Mrnjavac <teo@kde.org>
 *   Copyright 2014, Enno Gottschalk <mrmaffen@googlemail.com>
 *
 *   Tomahawk is free software: you can redistribute it and/or modify
 *   it under the terms of the GNU General Public License as published by
 *   the Free Software Foundation, either version 3 of the License, or
 *   (at your option) any later version.
 *
 *   Tomahawk is distributed in the hope that it will be useful,
 *   but WITHOUT ANY WARRANTY; without even the implied warranty of
 *   MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
 *   GNU General Public License for more details.
 *
 *   You should have received a copy of the GNU General Public License
 *   along with Tomahawk. If not, see <http://www.gnu.org/licenses/>.
 */

var SubsonicResolver = Tomahawk.extend(Tomahawk.Resolver, {

    apiVersion: 0.9,

    settings: {
        name: 'Subsonic / Navidrome',
        icon: 'subsonic-icon.png',
        weight: 70,
        timeout: 8
    },

    _subsonicApiVersion: "1.8.0",

    getConfigUi: function () {
        var uiData = Tomahawk.readBase64("config.ui");
        return {
            "widget": uiData,
            fields: [{
                name: "subsonic_url",
                widget: "subsonic_url_edit",
                property: "text"
            }, {
                name: "user",
                widget: "user_edit",
                property: "text"
            }, {
                name: "password",
                widget: "password_edit",
                property: "text"
            }],
            images: [{
                "subsonic.png": Tomahawk.readBase64("subsonic.png")
            }]
        };
    },

    /**
     * Defines this Resolver's config dialog UI.
     */
    configUi: [
        {
            type: "textview",
            text: "Connect to Navidrome or a Subsonic-compatible server."
        },
        {
            id: "subsonic_url",
            type: "textfield",
            label: "Server URL",
            defaultValue: "http://localhost:4040/"
        },
        {
            id: "user",
            type: "textfield",
            label: "Username"
        },
        {
            id: "password",
            type: "textfield",
            label: "Password",
            isPassword: true
        }
    ],

    newConfigSaved: function (newConfig) {
        Tomahawk.log("newConfigSaved User: " + newConfig.user);

        if (this.user !== newConfig.user ||
            this.password !== newConfig.password ||
            this.subsonic_url !== newConfig.subsonic_url) {
            Tomahawk.log("Invalidating cache");
            var that = this;
            subsonicCollection.wipe({id: subsonicCollection.settings.id}).then(function () {
                Tomahawk.localStorage.removeItem("subsonic_last_cache_update");
                that.init();
            });
        }
    },

    _hexEncode: function (string) {
        return "enc:" + CryptoJS.enc.Utf8.parse(string).toString(CryptoJS.enc.Hex);
    },

    init: function () {
        var userConfig = this._sanitizeConfig(this.getUserConfig());
        if (!userConfig.user || !userConfig.password) {
            Tomahawk.log("Subsonic Resolver not properly configured!");
            return;
        }

        this.user = userConfig.user;
        this.user = this.user.trim();
        this.password = this._hexEncode(userConfig.password);
        this.subsonic_url = userConfig.subsonic_url || "";

        this._ensureCollection();
    },

    _sanitizeConfig: function (config) {
        if (!config.subsonic_url) {
            config.subsonic_url = "http://localhost:4040";
        } else {
            var explicitScheme = /^https?:\/\//i.test(config.subsonic_url);
            if (!explicitScheme) {
                // couldn't find a proper protocol, so we default to "http://"
                config.subsonic_url = "http://" + config.subsonic_url;
            }
            var url = new URL(config.subsonic_url);
            if (!explicitScheme && !url.port) {
                url.port = 4040;
            }
            config.subsonic_url = url.toString().replace(/\/+$/, "");
        }

        return config;
    },

    _buildStreamUrl: function (id) {
        return this.subsonic_url + "/rest/stream.view" +
            "?u=" + encodeURIComponent(this.user) +
            "&p=" + encodeURIComponent(this.password) +
            "&v=" + this._subsonicApiVersion +
            "&c=tomahawk" +
            "&f=json" +
            "&id=" + encodeURIComponent(id);
    },

    getStreamUrl: function (params) {
        var prefix = "subsonic://track/";
        if (params.url.indexOf(prefix) !== 0) {
            return params;
        }
        return {url: this._buildStreamUrl(decodeURIComponent(params.url.slice(prefix.length)))};
    },

    _convertTracks: function (results) {
        var tracks = [];
        for (var i = 0; results && i < results.length; i++) {
            var result = results[i];
            if (!result.isDir && !result.isVideo && (!result.type || result.type === "music")) {
                tracks.push({
                    artist: result.artist,
                    album: result.album,
                    track: result.title,
                    albumpos: result.track,
                    source: this.settings.name,
                    size: result.size,
                    duration: result.duration,
                    bitrate: result.bitRate,
                    url: "subsonic://track/" + encodeURIComponent(result.id),
                    extension: result.suffix,
                    year: result.year
                });
            }
        }
        return tracks;
    },

    _ensureCollection: function () {
        var that = this;

        return subsonicCollection.revision({
            id: subsonicCollection.settings.id
        }).then(function (result) {
            var lastCollectionUpdate = window.localStorage["subsonic_last_collection_update"];
            if (lastCollectionUpdate && lastCollectionUpdate == result) {
                Tomahawk.log("Collection database has not been changed since last time.");
                var ifModifiedSince;
                if (window.localStorage["subsonic_last_cache_update"]) {
                    ifModifiedSince = window.localStorage["subsonic_last_cache_update"];
                }
                return that._fetchAndStoreCollection(ifModifiedSince);
            } else {
                Tomahawk.log("Collection database has been changed. Wiping and re-fetching...");
                return subsonicCollection.wipe({
                    id: subsonicCollection.settings.id
                }).then(function () {
                    return that._fetchAndStoreCollection();
                });
            }
        });
    },

    _fetchAndStoreCollection: function (ifModifiedSince) {
        var that = this;

        if (!this._requestPromise) {
            Tomahawk.log("Checking if collection needs to be updated");
            var time = Date.now();

            var url = this.subsonic_url + "/rest/getIndexes.view";
            var settings = {
                data: {
                    c: "tomahawk",
                    f: "json",
                    p: this.password,
                    u: this.user,
                    v: this._subsonicApiVersion
                }
            };
            if (ifModifiedSince) {
                settings.data.ifModifiedSince = ifModifiedSince;
            }
            this._requestPromise = Tomahawk.get(url, settings).then(function (response) {
                var artists = response["subsonic-response"].indexes;
                if (artists) {
                    Tomahawk.log("Collection needs to be updated");

                    var seen = Object.create(null);
                    function walk(id) {
                        if (seen[id]) {
                            return Promise.resolve([]);
                        }
                        seen[id] = true;
                        return Tomahawk.get(that.subsonic_url + "/rest/getMusicDirectory.view", {
                            data: {
                                c: "tomahawk", f: "json", p: that.password, u: that.user,
                                v: that._subsonicApiVersion, id: id
                            }
                        }).then(function (response) {
                            var directory = response["subsonic-response"].directory;
                            var children = directory.child || [];
                            return Promise.all(children.filter(function (child) {
                                return child.isDir;
                            }).map(function (child) {
                                return walk(child.id);
                            })).then(function (descendants) {
                                return that._convertTracks(children).concat(...descendants);
                            });
                        });
                    }

                    var promises = (artists.index || []).reduce(function (pending, index) {
                        return pending.concat(index.artist.map(function (artist) {
                            return walk(artist.id);
                        }));
                    }, []);

                    return Promise.all(promises).then(function (tracksList) {
                        var tracks = [];
                        for (var i = 0; i < tracksList.length; i++) {
                            tracks = tracks.concat(tracksList[i]);
                        }
                        return subsonicCollection.addTracks({
                            id: subsonicCollection.settings.id,
                            tracks: tracks
                        }).then(function (newRevision) {
                            Tomahawk.log("Updated cache in " + (Date.now() - time) + "ms");
                            window.localStorage["subsonic_last_cache_update"]
                                = response["subsonic-response"].indexes.lastModified;
                            window.localStorage["subsonic_last_collection_update"] = newRevision;
                        });
                    });
                } else {
                    Tomahawk.log("Collection doesn't need to be updated");
                    return subsonicCollection.addTracks({
                        id: subsonicCollection.settings.id,
                        tracks: []
                    });
                }
            }).then(function () {
                Tomahawk.PluginManager.registerPlugin("collection", subsonicCollection);
            }, function (xhr) {
                Tomahawk.log("Tomahawk.get failed: " + xhr.status + " - "
                    + xhr.statusText + " - " + xhr.responseText);
            }).then(function () {
                that._requestPromise = undefined;
            }, function (error) {
                that._requestPromise = undefined;
                throw error;
            });
        }
        return this._requestPromise;
    },

    testConfig: function (config) {
        config = this._sanitizeConfig(config);
        var url = config.subsonic_url + "/rest/ping.view";
        var settings = {
            data: {
                u: config.user,
                p: this._hexEncode(config.password || ""),
                v: this._subsonicApiVersion,
                c: "tomahawk",
                f: "json"
            }
        };
        return Tomahawk.get(url, settings).then(function (response) {
                if (response && response["subsonic-response"]
                    && response["subsonic-response"].status) {
                    if (response["subsonic-response"].status === "ok") {
                        return Tomahawk.ConfigTestResultType.Success;
                    } else {
                        if (response["subsonic-response"].error) {
                            if (response["subsonic-response"].error.code === 40) {
                                return Tomahawk.ConfigTestResultType.InvalidCredentials;
                            } else if (response["subsonic-response"].error.code === 50) {
                                return Tomahawk.ConfigTestResultType.InvalidAccount;
                            } else if (response["subsonic-response"].error.message) {
                                return response["subsonic-response"].error.message;
                            }
                        } else {
                            return Tomahawk.ConfigTestResultType.CommunicationError;
                        }
                    }
                } else {
                    return Tomahawk.ConfigTestResultType.CommunicationError;
                }
            }, function (xhr) {
                if (xhr.status == 404 || xhr.status == 0) {
                    return Tomahawk.ConfigTestResultType.CommunicationError;
                } else {
                    return xhr.responseText.trim();
                }
            }
        );
    }

});

Tomahawk.resolver.instance = SubsonicResolver;

var subsonicCollection = Tomahawk.extend(Tomahawk.Collection, {
    resolver: SubsonicResolver,
    settings: {
        id: "subsonic",
        prettyname: "Subsonic / Navidrome",
        description: SubsonicResolver.subsonic_url,
        iconfile: "contents/images/icon.png",
        trackcount: 0
    }
});
