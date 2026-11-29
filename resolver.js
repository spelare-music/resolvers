/* The packager supplies service, port and name for each resolver. */
function serviceResolver(service, port, name, playlistUrlPattern) {
    var base = 'http://127.0.0.1:' + port;
    var youtube = service === 'youtube-music';
    var soundcloud = service === 'soundcloud';
    var tidal = service === 'tidal';
    var playlistUrl = playlistUrlPattern ? new RegExp(playlistUrlPattern, 'i') : null;
    var trackPattern = {tidal: /^[0-9]{1,20}$/, soundcloud: /^[0-9]{1,20}$/, spotify: /^[a-zA-Z0-9]{22}$/,
        'youtube-music': /^[a-zA-Z0-9_-]{11}$/}[service];
    var mimetype = {tidal: 'audio/mp4', soundcloud: 'audio/*', spotify: 'audio/wav', 'youtube-music': 'audio/*'}[service];

    function trackId(url) {
        var match;
        if (tidal) {
            match = /^https?:\/\/(?:(?:www|listen)\.)?tidal\.com\/(?:browse\/)?(?:track\/|album\/[0-9]+\/track\/)([0-9]{1,20})\/?(?:[?#].*)?$/i.exec(url);
        } else if (youtube && /^https?:\/\/music\.youtube\.com\/watch\?[^#]+/i.test(url)) {
            match = /(?:^|&)v=([a-zA-Z0-9_-]{11})(?:&|$)/.exec(url.split('#')[0].slice(url.indexOf('?') + 1));
        }
        return match ? match[1] : null;
    }

    function soundcloudTrackUrl(url) {
        if (/^https?:\/\/(?:www\.)?soundcloud\.com\/[a-z0-9_-]+\/(?!sets(?:[/?#]|$))[a-z0-9_-]+\/?(?:[?#].*)?$/i.test(url)) {
            return url.replace(/^http:/i, 'https:');
        }
        return null;
    }

    function playlistId(url) {
        var match = playlistUrl && playlistUrl.exec(url);
        return match ? match[1].toLowerCase() : null;
    }

    function prepareTracks(tracks) {
        return tracks.filter(function (track) {
            return track && trackPattern.test(track.id) && track.artist && track.track;
        }).map(function (track) {
            track.url = service + '://track/' + track.id;
            track.hint = track.url;
            track.checked = true;
            track.mimetype = mimetype;
            return track;
        });
    }

    function request(path, data) {
        return Tomahawk.get(base + path, {
            data: data,
            rawResponse: true,
            headers: { 'User-Agent': 'TomahawkResolver/1' }
        }).then(function (response) {
            if (response.status !== 200) {
                throw new Error(name + ' resolver service request failed (' + response.status + ')');
            }
            return JSON.parse(response.responseText);
        });
    }

    function registerCatalog() {
        var types = Tomahawk.InfoSystem.InfoType;
        var pendingArtists = Object.create(null);

        function artistDetail(artist) {
            if (!pendingArtists[artist]) {
                pendingArtists[artist] = request('/catalog', { artist: artist }).then(function (detail) {
                    delete pendingArtists[artist];
                    return detail;
                }, function () {
                    delete pendingArtists[artist];
                    return {};
                });
            }
            return pendingArtists[artist];
        }

        Tomahawk.PluginManager.registerPlugin('infoPlugin', Tomahawk.extend(Tomahawk.InfoSystem.InfoPlugin, {
            supportedGetTypes: function () {
                var supported = [types.InfoAlbumSongs, types.InfoArtistBiography, types.InfoArtistImages, types.InfoArtistReleases];
                return tidal ? supported.concat(types.InfoTrackCredits) : supported;
            },
            supportedPushTypes: function () { return []; },
            getInfo: function (type, criteria) {
                criteria.provider = service;
                if (type === types.InfoArtistImages) {
                    criteria.artwork = 'photo';
                }
                return { criteria: criteria };
            },
            notInCache: function (type, criteria) {
                var data;
                if (type === types.InfoTrackCredits) {
                    if (!criteria.tidalId) {
                        return {};
                    }
                    data = request('/credits', { id: criteria.tidalId });
                } else if (type === types.InfoAlbumSongs) {
                    data = request('/catalog', { artist: criteria.artist, album: criteria.album }).then(function (release) {
                        var tracks = prepareTracks(release.tracks);
                        tracks.forEach(function (track, index) {
                            track.albumpos = index + 1;
                        });
                        return { tracks: tracks, coverArtUrl: release.coverArtUrl };
                    });
                } else if (type === types.InfoArtistReleases) {
                    data = request('/catalog', { artist: criteria.artist, releases: 'true' });
                } else {
                    data = artistDetail(criteria.artist).then(function (artist) {
                        if (type === types.InfoArtistImages) {
                            return artist.image ? { url: artist.image } : {};
                        }
                        return artist.biography ? { biography: artist.biography } : {};
                    });
                }
                return data.then(function (result) {
                    return { data: result, maxAge: 24 * 60 * 60 * 1000 };
                }, function () {
                    return {};
                });
            }
        }));
    }

    return Tomahawk.extend(Tomahawk.Resolver, {
        apiVersion: 0.9,

        settings: { name: name, weight: 85, timeout: 45, playbackPriority: true,
                    icon: "resolver-icon.svg" },

        init: function () {
            var capabilities = playlistUrl ? TomahawkResolverCapability.PlaylistSync : 0;
            if (tidal || youtube || soundcloud) {
                capabilities |= TomahawkResolverCapability.UrlLookup;
            }
            Tomahawk.nativeReportCapabilities(capabilities);
            if (!soundcloud) {
                registerCatalog();
            }
        },

        canParseUrl: function (params) {
            return ((params.type === Tomahawk.UrlType.Any || params.type === Tomahawk.UrlType.Track) &&
                    (!!trackId(params.url) || (soundcloud && !!soundcloudTrackUrl(params.url)))) ||
                (tidal && (params.type === Tomahawk.UrlType.Any || params.type === Tomahawk.UrlType.Playlist) &&
                    !!playlistId(params.url));
        },

        lookupUrl: function (params) {
            if (soundcloud) {
                var url = soundcloudTrackUrl(params.url);
                if (!url) {
                    return {};
                }
                return request('/soundcloud-link', { url: url }).then(function (track) {
                    var result = prepareTracks([track])[0];
                    if (!result) {
                        return {};
                    }
                    result.type = Tomahawk.UrlType.Track;
                    return result;
                }, function () {
                    return {};
                });
            }
            var id = trackId(params.url);
            if (id) {
                return request('/track', { id: id }).then(function (track) {
                    var result = prepareTracks([track])[0];
                    if (!result) {
                        return {};
                    }
                    result.type = Tomahawk.UrlType.Track;
                    return result;
                }, function () {
                    return {};
                });
            }
            id = tidal && playlistId(params.url);
            if (!id) {
                return {};
            }
            return request('/playlist', { id: id }).then(function (playlist) {
                playlist.type = Tomahawk.UrlType.Playlist;
                playlist.guid = 'tidal-playlist-' + id;
                playlist.tracks = prepareTracks(playlist.tracks);
                return playlist;
            }, function () {
                return {};
            });
        },

        search: function (params) {
            if (!params.query) {
                return [];
            }
            return request('/search', { query: params.query, catalog: 'true' }).then(function (results) {
                results.tracks = prepareTracks(results.tracks);
                return results;
            });
        },

        resolve: function (params) {
            var prefix = service + '://track/';
            var hint = params.hint || '';
            var id = hint.slice(prefix.length);
            if (hint.indexOf(prefix) === 0 && trackPattern.test(id)) {
                var result = {
                    artist: params.artist,
                    track: params.track,
                    album: params.album,
                    duration: params.duration,
                    url: hint,
                    hint: hint,
                    checked: true,
                    mimetype: mimetype
                };
                if (params.playback || params.duration > 0) {
                    return [result];
                }
                return request('/track', { id: id }).then(function (track) {
                    if (track && track.id === id && track.duration > 0) {
                        result.duration = track.duration;
                    }
                    return [result];
                }, function () {
                    return [result];
                });
            }
            return request('/search', {
                query: [params.artist, params.track].join(' '),
                qid: params.qid,
                playback: params.playback ? 'true' : 'false'
            }).then(prepareTracks);
        },

        playlistSync: function (params) {
            return Tomahawk.post(base + '/playlist-sync', {
                data: params,
                dataFormat: 'json',
                rawResponse: true,
                headers: { 'User-Agent': 'TomahawkResolver/1' }
            }).then(function (response) {
                return response.status === 200 ? JSON.parse(response.responseText)
                    : { error: name + ' playlist request failed (HTTP ' + response.status + ').' };
            }, function () {
                return { error: name + ' playlist request failed.' };
            });
        },

        prioritize: function (params) {
            return request('/prioritize', { qid: params.qid });
        },

        getStreamUrl: function (params) {
            var prefix = service + '://track/';
            var id = params.url.slice(prefix.length);
            if (params.url.indexOf(prefix) !== 0 || !trackPattern.test(id)) {
                throw new Error('Invalid ' + name + ' track URL');
            }
            return request('/playback', { id: id });
        }
    });
}
