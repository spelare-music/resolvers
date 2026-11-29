#include "ListenBrainzAccount.h"

#include "TomahawkSettings.h"
#include "PlaylistSync.h"
#include "Query.h"
#include "Source.h"
#include "SourceList.h"
#include "ViewManager.h"
#include "accounts/AccountManager.h"
#include "TomahawkVersion.h"
#include "accounts/AccountConfigWidget.h"
#include "infosystem/InfoSystem.h"
#include "utils/Logger.h"
#include "utils/NetworkAccessManager.h"
#include "utils/TomahawkUtils.h"
#include "utils/TomahawkUtilsGui.h"
#include "utils/ImageRegistry.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDeadlineTimer>
#include <QFormLayout>
#include <QInputDialog>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QLineEdit>
#include <QMessageBox>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QPushButton>
#include <QQueue>
#include <QSet>
#include <QStringList>
#include <QTimer>
#include <QUrlQuery>
#include <QUuid>
#include <atomic>
#include <functional>
#include <QRegularExpression>
#include <utility>

namespace Tomahawk::Accounts
{

namespace
{
using Response = std::function<void( int, QJsonDocument )>;

void request( QObject* context, const QString& token, const QString& path, Response callback,
              const QUrlQuery& query = {}, const QJsonObject& body = {} )
{
    QUrl url( QStringLiteral( "https://api.listenbrainz.org/1/" ) + path );
    url.setQuery( query );
    QNetworkRequest req( url );
    req.setHeader( QNetworkRequest::UserAgentHeader, "Spelare/1.0 (https://github.com/spelare-music/player)" );
    req.setRawHeader( "Authorization", "Token " + token.toUtf8() );
    req.setAttribute( QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::ManualRedirectPolicy );
    req.setTransferTimeout( 12000 );
    auto* nam = Utils::nam();
    QNetworkReply* reply;
    if ( body.isEmpty() )
        reply = nam->get( req );
    else
    {
        req.setHeader( QNetworkRequest::ContentTypeHeader, "application/json" );
        reply = nam->post( req, QJsonDocument( body ).toJson( QJsonDocument::Compact ) );
    }
    QObject::connect( reply, &QNetworkReply::finished, reply, &QObject::deleteLater );
    QObject::connect( reply, &QNetworkReply::finished, context, [reply, callback] {
        callback( reply->attribute( QNetworkRequest::HttpStatusCodeAttribute ).toInt(),
                  QJsonDocument::fromJson( reply->readAll() ) );
    } );
}

QString mbid( const QString& value )
{
    const QUuid id( value.section( '/', -1 ) );
    return id.isNull() ? QString() : id.toString( QUuid::WithoutBraces );
}

QString normalizedName( const QString& value )
{
    return value.normalized( QString::NormalizationForm_KC ).simplified().toCaseFolded();
}

QString recordingArtist( const QJsonObject& recording )
{
    QString credit;
    for ( const auto& item : recording.value( "artist-credit" ).toArray() )
    {
        const auto part = item.toObject();
        credit += part.value( "name" ).toString() + part.value( "joinphrase" ).toString();
    }
    return credit;
}

QString exactRecording( const QJsonDocument& doc, const QString& artist, const QString& title, const QString& album )
{
    QSet<QString> recordings;
    QSet<QString> releaseMatches;
    const QString wantedArtist = normalizedName( artist );
    const QString wantedTitle = normalizedName( title );
    const QString wantedAlbum = normalizedName( album );
    for ( const auto& value : doc.object().value( "recordings" ).toArray() )
    {
        const auto recording = value.toObject();
        if ( normalizedName( recording.value( "title" ).toString() ) != wantedTitle )
            continue;
        const auto id = mbid( recording.value( "id" ).toString() );
        if ( id.isEmpty() || normalizedName( recordingArtist( recording ) ) != wantedArtist )
            continue;
        recordings.insert( id );
        if ( !wantedAlbum.isEmpty() )
            for ( const auto& release : recording.value( "releases" ).toArray() )
                if ( normalizedName( release.toObject().value( "title" ).toString() ) == wantedAlbum )
                    releaseMatches.insert( id );
    }
    const auto& candidates = releaseMatches.isEmpty() ? recordings : releaseMatches;
    return candidates.size() == 1 ? *candidates.cbegin() : QString();
}

void requestMusicBrainzRecordings( QObject* context, const QString& query, Response callback, bool allowRetry = true )
{
    QUrl url( QStringLiteral( "https://musicbrainz.org/ws/2/recording/" ) );
    url.setQuery( "fmt=json&limit=25&query=" + QString::fromLatin1( QUrl::toPercentEncoding( query ) ), QUrl::StrictMode );

    static QDeadlineTimer nextRequest;
    const auto delay = nextRequest.remainingTime();
    nextRequest.setRemainingTime( delay + 1100 );
    QTimer::singleShot( delay, context, [context, url, query, callback, allowRetry] {
        QNetworkRequest req( url );
        req.setHeader( QNetworkRequest::UserAgentHeader, "Spelare/1.0 (https://github.com/spelare-music/player)" );
        req.setTransferTimeout( 12000 );
        req.setAttribute( QNetworkRequest::Http2AllowedAttribute, false );
        auto* reply = Utils::nam()->get( req );
        QObject::connect( reply, &QNetworkReply::finished, reply, &QObject::deleteLater );
        QObject::connect( reply, &QNetworkReply::finished, context, [context, reply, query, callback, allowRetry] {
            const int status = reply->attribute( QNetworkRequest::HttpStatusCodeAttribute ).toInt();
            const int retryAfter = reply->rawHeader( "Retry-After" ).toInt();
            if ( allowRetry && ( status == 429 || status == 503 ) && retryAfter <= 10 )
            {
                QTimer::singleShot( qMax( 1500, qMax( 0, retryAfter ) * 1000 ), context, [context, query, callback] {
                    requestMusicBrainzRecordings( context, query, callback, false );
                } );
                return;
            }
            if ( status != 200 )
                tDebug() << "MusicBrainz playlist lookup failed" << status << reply->error();
            callback( status, QJsonDocument::fromJson( reply->readAll() ) );
        } );
    } );
}

void lookupMusicBrainzRecording( QObject* context, const QString& artist, const QString& title, Response callback )
{
    const auto quoted = []( QString value ) {
        value.replace( '\\', QStringLiteral( "\\\\" ) ).replace( '"', QStringLiteral( "\\\"" ) );
        return '"' + value + '"';
    };
    requestMusicBrainzRecordings( context, "recording:" + quoted( title ) + " AND artist:" + quoted( artist ), callback );
}

void fillPlaylistMetadata( QObject* context, QVariantList tracks, const std::function<void( QVariantList )>& done )
{
    QStringList keys;
    for ( const auto& value : tracks )
    {
        const auto track = value.toMap();
        const auto id = track.value( "id" ).toString();
        if ( !id.isEmpty() && ( track.value( "artist" ).toString().isEmpty()
                            || track.value( "track" ).toString().isEmpty() || !track.value( "duration" ).toInt() ) )
            keys.append( "rid:" + id );
    }
    keys.removeDuplicates();
    if ( keys.isEmpty() )
    {
        done( tracks );
        return;
    }
    constexpr int batchSize = 20;
    const auto pending = QSharedPointer<int>::create( ( keys.size() + batchSize - 1 ) / batchSize );
    const auto rows = QSharedPointer<QVariantList>::create( std::move( tracks ) );
    for ( int offset = 0; offset < keys.size(); offset += batchSize )
        requestMusicBrainzRecordings( context, keys.mid( offset, batchSize ).join( " OR " ),
            [pending, rows, done]( int status, const QJsonDocument& doc ) {
                if ( status == 200 )
                {
                    QHash<QString, QJsonObject> recordings;
                    for ( const auto& candidate : doc.object().value( "recordings" ).toArray() )
                    {
                        const auto recording = candidate.toObject();
                        recordings.insert( mbid( recording.value( "id" ).toString() ), recording );
                    }
                    for ( auto& row : *rows )
                    {
                        auto track = row.toMap();
                        const auto recording = recordings.value( track.value( "id" ).toString() );
                        if ( recording.isEmpty() )
                            continue;
                        if ( track.value( "artist" ).toString().isEmpty() )
                            track["artist"] = recordingArtist( recording );
                        if ( track.value( "track" ).toString().isEmpty() )
                            track["track"] = recording.value( "title" ).toString();
                        const auto releases = recording.value( "releases" ).toArray();
                        if ( track.value( "album" ).toString().isEmpty() && !releases.isEmpty() )
                            track["album"] = releases.first().toObject().value( "title" ).toString();
                        if ( !track.value( "duration" ).toInt() )
                            track["duration"] = recording.value( "length" ).toInt() / 1000;
                        row = track;
                    }
                }
                if ( --*pending == 0 )
                    done( *rows );
            } );
}

QString accountKey( const QString& token )
{
    return QString::fromLatin1( QCryptographicHash::hash( token.toUtf8(), QCryptographicHash::Sha256 ).toHex() );
}

QJsonObject playlistBody( const QStringList& ids, const QString& title = {} )
{
    QJsonArray tracks;
    for ( const auto& id : ids )
        tracks.append( QJsonObject{ { "identifier", "https://musicbrainz.org/recording/" + id } } );
    QJsonObject playlist { { "track", tracks } };
    if ( !title.isEmpty() )
    {
        playlist.insert( "title", title );
        playlist.insert( "extension", QJsonObject {{ "https://musicbrainz.org/doc/jspf#playlist", QJsonObject {{ "public", false }} }} );
    }
    return { { "playlist", playlist } };
}

QString trackKey( const QString& artist, const QString& title, const QString& album )
{
    return QStringList { artist.trimmed(), title.trimmed(), album.trimmed() }.join( QChar( 0x1f ) ).toCaseFolded();
}

void addPublicSource( QJsonObject& metadata, const QString& resultUrl )
{
    static const QRegularExpression spotify( QStringLiteral( R"(^spotify://track/([A-Za-z0-9]{22})$)" ) );
    static const QRegularExpression tidal( QStringLiteral( R"(^tidal://track/([0-9]{1,20})$)" ) );
    static const QRegularExpression youtube( QStringLiteral( R"(^youtube-music://track/([A-Za-z0-9_-]{11})$)" ) );
    static const QRegularExpression netease( QStringLiteral( R"(^netease://track/([0-9]+)$)" ) );
    static const QRegularExpression bandcamp( QStringLiteral( R"(^bandcamp://track/([a-z0-9-]+)/([a-z0-9-]+)$)" ) );

    const auto spotifyTrack = spotify.match( resultUrl );
    const auto tidalTrack = tidal.match( resultUrl );
    const auto youtubeTrack = youtube.match( resultUrl );
    const auto neteaseTrack = netease.match( resultUrl );
    const auto bandcampTrack = bandcamp.match( resultUrl );
    if ( spotifyTrack.hasMatch() )
    {
        const QString url = QStringLiteral( "https://open.spotify.com/track/" ) + spotifyTrack.captured( 1 );
        metadata.insert( "origin_url", url );
        metadata.insert( "music_service", "spotify.com" );
        metadata.insert( "spotify_id", url );
    }
    else if ( tidalTrack.hasMatch() )
    {
        metadata.insert( "origin_url", QStringLiteral( "https://tidal.com/track/" ) + tidalTrack.captured( 1 ) );
        metadata.insert( "music_service", "tidal.com" );
    }
    else if ( youtubeTrack.hasMatch() )
    {
        metadata.insert( "origin_url", QStringLiteral( "https://music.youtube.com/watch?v=" ) + youtubeTrack.captured( 1 ) );
        metadata.insert( "music_service", "music.youtube.com" );
    }
    else if ( neteaseTrack.hasMatch() )
    {
        metadata.insert( "origin_url", QStringLiteral( "https://music.163.com/song?id=" ) + neteaseTrack.captured( 1 ) );
        metadata.insert( "music_service", "music.163.com" );
    }
    else if ( bandcampTrack.hasMatch() )
    {
        metadata.insert( "origin_url", QStringLiteral( "https://%1.bandcamp.com/track/%2" )
            .arg( bandcampTrack.captured( 1 ), bandcampTrack.captured( 2 ) ) );
        metadata.insert( "music_service", "bandcamp.com" );
    }
}
}

class ListenBrainzInfoPlugin : public InfoSystem::InfoPlugin
{
public:
    ListenBrainzInfoPlugin()
    {
        setFriendlyName( QStringLiteral( "ListenBrainz" ) );
        m_supportedPushTypes << InfoSystem::InfoSubmitNowPlaying << InfoSystem::InfoSubmitListenBrainzListen
                             << InfoSystem::InfoLove << InfoSystem::InfoUnLove;
    }

    void setToken( const QString& token )
    {
        if ( m_token == token )
            return;
        m_token = token;
        m_feedbackRefresh = false;
        m_feedbackVersion++;
        m_feedback.clear();
        m_recordingMsids.clear();
        m_pending.clear();
        m_listens.clear();
        if ( m_reply )
            m_reply->abort();
        if ( m_feedbackTimer )
            refreshLoves();
    }

protected:
    void init() override
    {
        m_feedbackTimer = new QTimer( this );
        connect( m_feedbackTimer, &QTimer::timeout, this, [this] { refreshLoves(); } );
        m_feedbackTimer->start( 5 * 60 * 1000 );
        refreshLoves();
    }
    void getInfo( InfoSystem::InfoRequestData ) override {}
    void notInCacheSlot( InfoSystem::InfoStringHash, InfoSystem::InfoRequestData ) override {}

    void pushInfo( InfoSystem::InfoPushData data ) override
    {
        const auto playing = data.infoPair.second.toMap();
        if ( data.type == InfoSystem::InfoLove || data.type == InfoSystem::InfoUnLove )
        {
            if ( !m_token.isEmpty() )
            {
                const auto track = playing.value( "trackinfo" ).value<InfoSystem::InfoStringHash>();
                m_feedback.enqueue( { track, data.type == InfoSystem::InfoLove ? 1 : 0 } );
                ++m_feedbackVersion;
                submitFeedback();
            }
            return;
        }
        const bool single = data.type == InfoSystem::InfoSubmitListenBrainzListen;
        if ( ( !single && data.type != InfoSystem::InfoSubmitNowPlaying ) || m_token.isEmpty() )
            return;
        if ( playing.value( "private" ).value<TomahawkSettings::PrivateListeningMode>() != TomahawkSettings::PublicListening )
        {
            m_pending.clear();
            return;
        }

        const auto track = playing.value( "trackinfo" ).value<InfoSystem::InfoStringHash>();
        const QString artist = track.value( "artist" ).trimmed();
        const QString title = track.value( "title" ).trimmed();
        if ( artist.isEmpty() || title.isEmpty() )
            return;

        QJsonObject metadata { { "artist_name", artist }, { "track_name", title } };
        const QString album = track.value( "album" ).trimmed();
        if ( !album.isEmpty() )
            metadata.insert( "release_name", album );

        const QString version = TomahawkUtils::appFriendlyVersion();
        QJsonObject additional {
            { "submission_client", TOMAHAWK_APPLICATION_NAME }, { "submission_client_version", version },
            { "media_player", TOMAHAWK_APPLICATION_NAME }, { "media_player_version", version }
        };
        const int duration = track.value( "duration" ).toInt();
        if ( duration > 0 )
            additional.insert( "duration_ms", qint64( duration ) * 1000 );
        if ( track.value( "albumpos" ).toUInt() > 0 )
            additional.insert( "tracknumber", track.value( "albumpos" ) );
        if ( track.value( "discnumber" ).toUInt() > 0 )
            additional.insert( "discnumber", int( track.value( "discnumber" ).toUInt() ) );
        const QString albumArtist = track.value( "albumartist" ).trimmed();
        if ( !albumArtist.isEmpty() )
            additional.insert( "release_artist_name", albumArtist );
        const QString composer = track.value( "composer" ).trimmed();
        if ( !composer.isEmpty() )
            additional.insert( "composer", composer );
        addPublicSource( additional, playing.value( "resultUrl" ).toString() );
        const qint64 timestamp = playing.value( "listened_at" ).toLongLong();
        if ( single )
        {
            const qint64 played = playing.value( "duration_played_ms" ).toLongLong();
            if ( timestamp <= 0 || played <= 0 )
                return;
            additional.insert( "duration_played_ms", played );
        }
        metadata.insert( "additional_info", additional );

        QJsonObject listen { { "track_metadata", metadata } };
        if ( single )
            listen.insert( "listened_at", timestamp );
        const QByteArray payload = QJsonDocument( QJsonObject {
            { "listen_type", single ? "single" : "playing_now" },
            { "payload", QJsonArray { listen } }
        } ).toJson( QJsonDocument::Compact );
        if ( single )
            m_listens.enqueue( payload );
        else
            m_pending = payload;
        submitPending();
    }

private:
    void submitFeedback()
    {
        if ( m_submittingFeedback || m_feedback.isEmpty() )
            return;
        m_submittingFeedback = true;
        const auto [track, score] = m_feedback.head();
        const QString token = m_token;
        QUrlQuery query;
        query.addQueryItem( "artist_name", track.value( "artist" ) );
        query.addQueryItem( "recording_name", track.value( "title" ) );
        query.addQueryItem( "release_name", track.value( "album" ) );
        const QString key = trackKey( track.value( "artist" ), track.value( "title" ), track.value( "album" ) );
        const auto finish = [this, token]( bool ok ) {
            m_submittingFeedback = false;
            if ( token == m_token && !m_feedback.isEmpty() )
            {
                m_feedback.dequeue();
                if ( !ok )
                    tLog() << "ListenBrainz could not sync recording feedback.";
                else
                    ++m_feedbackVersion;
            }
            submitFeedback();
            if ( ok && !m_submittingFeedback )
                refreshLoves();
        };
        request( this, token, "metadata/lookup/", [this, token, key, score, finish]( int status, const QJsonDocument& json ) {
            const QString recording = status == 200 ? mbid( json.object().value( "recording_mbid" ).toString() ) : QString();
            const QString msid = m_recordingMsids.value( key );
            if ( token != m_token || ( recording.isEmpty() && msid.isEmpty() ) )
            {
                finish( false );
                return;
            }
            request( this, token, "feedback/recording-feedback",
                     [finish]( int status, const QJsonDocument& ) { finish( status == 200 ); }, {},
                     { { recording.isEmpty() ? "recording_msid" : "recording_mbid", recording.isEmpty() ? msid : recording },
                       { "score", score } } );
        }, query );
    }

    void refreshLoves()
    {
        if ( m_token.isEmpty() || m_feedbackRefresh || m_submittingFeedback )
            return;
        m_feedbackRefresh = true;
        const QString token = m_token;
        const int version = m_feedbackVersion.load();
        request( this, token, "validate-token", [this, token, version]( int status, const QJsonDocument& json ) {
            if ( token != m_token )
                return;
            const QString user = json.object().value( "user_name" ).toString();
            if ( status == 200 && !user.isEmpty() && version == m_feedbackVersion )
                readFeedback( token, user, version, 0, {} );
            else
                m_feedbackRefresh = false;
        } );
    }

    void readFeedback( const QString& token, const QString& user, int version, int offset, QVariantMap remote )
    {
        QUrlQuery query;
        query.addQueryItem( "score", "1" );
        query.addQueryItem( "count", "100" );
        query.addQueryItem( "offset", QString::number( offset ) );
        query.addQueryItem( "metadata", "true" );
        const QString path = "feedback/user/" + QString::fromLatin1( QUrl::toPercentEncoding( user ) ) + "/get-feedback";
        request( this, token, path, [this, token, user, version, offset, remote = std::move( remote )]( int status, const QJsonDocument& json ) mutable {
            if ( token != m_token )
                return;
            if ( status != 200 || version != m_feedbackVersion || !json.object().value( "feedback" ).isArray() )
            {
                m_feedbackRefresh = false;
                return;
            }
            const auto feedback = json.object().value( "feedback" ).toArray();
            for ( const auto& row : feedback )
            {
                const auto item = row.toObject();
                QString id = item.value( "recording_mbid" ).toString();
                if ( id.isEmpty() )
                    id = item.value( "recording_msid" ).toString();
                if ( id.isEmpty() )
                    continue;
                remote.insert( id, item.value( "track_metadata" ).toObject().toVariantMap() );
            }
            if ( !feedback.isEmpty() && offset + feedback.size() < json.object().value( "total_count" ).toInt() )
            {
                readFeedback( token, user, version, offset + feedback.size(), std::move( remote ) );
                return;
            }

            m_feedbackRefresh = false;
            QMetaObject::invokeMethod( QCoreApplication::instance(), [remote = std::move( remote ), token, version,
                                                                        plugin = QPointer<ListenBrainzInfoPlugin>( this )] {
                if ( !plugin )
                    return;
                const auto account = ListenBrainzAccount::activeAccount();
                if ( !account || account->credentials().value( "token" ).toString() != token ||
                     version != plugin->m_feedbackVersion.load() )
                    return;
                auto* settings = TomahawkSettings::instance();
                const QString key = "listenbrainz/loves/" + accountKey( token );
                const auto previous = settings->value( key ).toMap();
                const auto apply = []( const QVariantMap& metadata, bool loved ) {
                    const QString artist = metadata.value( "artist_name" ).toString();
                    const QString title = metadata.value( "track_name" ).toString();
                    if ( !artist.isEmpty() && !title.isEmpty() )
                        Track::get( artist, title, metadata.value( "release_name" ).toString() )->setLoved( loved, false );
                };
                for ( auto it = remote.cbegin(); it != remote.cend(); ++it )
                {
                    if ( !previous.contains( it.key() ) || previous.value( it.key() ) != it.value() )
                        apply( it.value().toMap(), true );
                }
                for ( auto it = previous.cbegin(); it != previous.cend(); ++it )
                {
                    if ( !remote.contains( it.key() ) )
                        apply( it.value().toMap(), false );
                }
                settings->setValue( key, remote );
            }, Qt::QueuedConnection );
        }, query );
    }

    void submitPending()
    {
        if ( m_reply || ( m_pending.isEmpty() && m_listens.isEmpty() ) || m_token.isEmpty() )
            return;

        const bool nowPlaying = m_listens.isEmpty();
        QNetworkRequest request( QUrl( nowPlaying
            ? QStringLiteral( "https://api.listenbrainz.org/1/submit-listens?return_msid=true" )
            : QStringLiteral( "https://api.listenbrainz.org/1/submit-listens" ) ) );
        request.setHeader( QNetworkRequest::ContentTypeHeader, QStringLiteral( "application/json" ) );
        request.setHeader( QNetworkRequest::UserAgentHeader, "Spelare/1.0 (https://github.com/spelare-music/player)" );
        request.setRawHeader( "Authorization", "Token " + m_token.toUtf8() );
        request.setAttribute( QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::ManualRedirectPolicy );
        request.setTransferTimeout( 10000 );

        const QByteArray payload = m_listens.isEmpty() ? std::exchange( m_pending, QByteArray() ) : m_listens.dequeue();
        auto* reply = Utils::nam()->post( request, payload );
        m_reply = reply;
        connect( reply, &QNetworkReply::finished, this, [this, reply, nowPlaying, payload, token = m_token] {
            const int status = reply->attribute( QNetworkRequest::HttpStatusCodeAttribute ).toInt();
            if ( status == 200 && nowPlaying && token == m_token )
            {
                const QString msid = mbid( QJsonDocument::fromJson( reply->readAll() ).object().value( "recording_msid" ).toString() );
                if ( !msid.isEmpty() )
                {
                    const auto metadata = QJsonDocument::fromJson( payload ).object().value( "payload" ).toArray()
                        .at( 0 ).toObject().value( "track_metadata" ).toObject();
                    m_recordingMsids.insert( trackKey( metadata.value( "artist_name" ).toString(),
                        metadata.value( "track_name" ).toString(), metadata.value( "release_name" ).toString() ), msid );
                }
            }
            if ( status != 200 && reply->error() != QNetworkReply::OperationCanceledError )
                tLog() << "ListenBrainz submission failed. HTTP status:" << status;
            m_reply.clear();
            reply->deleteLater();
            submitPending();
        } );
    }

    QHash<QString, QString> m_recordingMsids;
    QTimer* m_feedbackTimer = nullptr;
    std::atomic<int> m_feedbackVersion = 0;
    bool m_feedbackRefresh = false;
    bool m_submittingFeedback = false;
    QQueue<QPair<InfoSystem::InfoStringHash, int>> m_feedback;
    QString m_token;
    QByteArray m_pending;
    QQueue<QByteArray> m_listens;
    QPointer< QNetworkReply > m_reply;
};

ListenBrainzAccount*
ListenBrainzAccount::activeAccount()
{
    if ( !AccountManager::instance() )
        return nullptr;
    for ( auto* account : AccountManager::instance()->accounts( StatusPushType ) )
    {
        if ( auto* listenBrainz = qobject_cast<ListenBrainzAccount*>( account ); listenBrainz && listenBrainz->isAuthenticated() )
            return listenBrainz;
    }
    return nullptr;
}

void
ListenBrainzAccount::importPlaylist( QWidget* parent )
{
    if ( !isAuthenticated() )
    {
        QMessageBox::information( parent, tr( "ListenBrainz" ), tr( "Save your ListenBrainz token and enable the account first." ) );
        return;
    }
    const auto input = QInputDialog::getText( parent, tr( "Import ListenBrainz Playlist" ),
        tr( "Playlist link or ID" ) ).trimmed();
    if ( input.isEmpty() )
        return;
    const auto id = mbid( QUrl( input ).path() );
    if ( id.isEmpty() )
    {
        QMessageBox::warning( parent, tr( "ListenBrainz" ), tr( "Enter a ListenBrainz playlist link or ID." ) );
        return;
    }
    PlaylistSync::instance()->importPlaylist( accountId(), id, parent );
}


QString
ListenBrainzAccount::playlistIdFromUrl( const QUrl& url )
{
    if ( ( url.scheme() != "http" && url.scheme() != "https" ) || !url.userInfo().isEmpty() )
        return {};
    const QString host = url.host();
    if ( host != "listenbrainz.org" && host != "www.listenbrainz.org" && host != "api.listenbrainz.org" )
        return {};
    const auto parts = url.path().split( '/', Qt::SkipEmptyParts );
    const int index = parts.indexOf( "playlist" );
    return index >= 0 && index + 1 < parts.size() ? mbid( parts.at( index + 1 ) ) : QString();
}

QString
ListenBrainzAccount::playlistTrackHintPrefix()
{
    return QStringLiteral( "musicbrainz://recording/" );
}

QString
ListenBrainzAccount::legacyPlaylistId( const QString& guid ) const
{
    return mbid( TomahawkSettings::instance()->value( "listenbrainz/playlists/" + accountKey( token() ) + '/' + guid ).toString() );
}


void
ListenBrainzAccount::playlistSyncRequest( const QVariantMap& command, const std::function<void( QVariantMap )>& done )
{
    const auto accountToken = token();
    const auto op = command.value( "op" ).toString();
    const auto id = mbid( command.value( "id" ).toString() );
    const auto response = [this, accountToken, done]( int status ) {
        if ( accountToken != token() )
        {
            done( { { "error", tr( "The ListenBrainz login changed during sync." ) } } );
            return false;
        }
        if ( status != 200 )
        {
            done( { { "error", status ? tr( "ListenBrainz playlist request failed (HTTP %1)." ).arg( status )
                                      : tr( "ListenBrainz is unreachable." ) } } );
            return false;
        }
        return true;
    };

    if ( op == "create" )
    {
        request( this, accountToken, "playlist/create", [response, done]( int status, const QJsonDocument& doc ) {
            if ( response( status ) )
                done( { { "id", mbid( doc.object().value( "playlist_mbid" ).toString() ) } } );
        }, {}, playlistBody( {}, command.value( "title" ).toString() ) );
        return;
    }
    if ( op == "match" )
    {
        const auto artist = command.value( "artist" ).toString().trimmed();
        const auto title = command.value( "track" ).toString().trimmed();
        const auto album = command.value( "album" ).toString().trimmed();
        if ( artist.isEmpty() || title.isEmpty() )
        {
            done( { { "id", QString() } } );
            return;
        }
        QJsonObject metadata { { "artist_name", artist }, { "recording_name", title } };
        if ( !album.isEmpty() )
            metadata.insert( "release_name", album );
        request( this, accountToken, "metadata/lookup/", [this, accountToken, artist, title, album, response, done](
            int status, const QJsonDocument& doc ) {
            if ( !response( status ) )
                return;
            const auto rows = doc.array();
            const auto id = rows.isEmpty() ? QString() : mbid( rows.first().toObject().value( "recording_mbid" ).toString() );
            if ( !id.isEmpty() )
            {
                done( { { "id", id } } );
                return;
            }
            lookupMusicBrainzRecording( this, artist, title,
                [this, accountToken, artist, title, album, done]( int status, const QJsonDocument& recordings ) {
                    if ( accountToken != token() )
                        done( { { "error", tr( "The ListenBrainz login changed during sync." ) } } );
                    else if ( status != 200 )
                        done( { { "error", tr( "MusicBrainz lookup is temporarily unavailable." ) } } );
                    else
                        done( { { "id", exactRecording( recordings, artist, title, album ) } } );
                } );
        }, {}, { { "recordings", QJsonArray{ metadata } } } );
        return;
    }
    if ( id.isEmpty() )
    {
        done( { { "error", tr( "Invalid ListenBrainz playlist ID." ) } } );
        return;
    }

    const QString path = "playlist/" + id;
    const auto readTrackId = []( const QJsonValue& value ) {
        const auto identifier = value.toObject().value( "identifier" );
        const auto identifiers = identifier.toArray();
        return mbid( identifiers.isEmpty() ? identifier.toString() : identifiers.first().toString() );
    };
    if ( op == "read" )
    {
        request( this, accountToken, path, [this, response, done, readTrackId]( int status, const QJsonDocument& doc ) {
            if ( !response( status ) )
                return;
            const auto playlist = doc.object().value( "playlist" ).toObject();
            if ( playlist.isEmpty() )
            {
                done( { { "error", tr( "ListenBrainz returned an incomplete playlist." ) } } );
                return;
            }
            QVariantList tracks;
            for ( const auto& value : playlist.value( "track" ).toArray() )
            {
                const auto track = value.toObject();
                tracks.append( QVariantMap{ { "id", readTrackId( value ) }, { "artist", track.value( "creator" ).toString() },
                    { "track", track.value( "title" ).toString() }, { "album", track.value( "album" ).toString() },
                    { "duration", track.value( "duration" ).toInt() / 1000 } } );
            }
            fillPlaylistMetadata( this, std::move( tracks ), [response, done, title = playlist.value( "title" ).toString()]( QVariantList rows ) {
                if ( response( 200 ) )
                    done( { { "title", title }, { "tracks", rows } } );
            } );
        } );
        return;
    }

    const auto written = [response, done]( int status, const QJsonDocument& ) {
        if ( response( status ) )
            done( { { "ok", true } } );
    };
    if ( op == "add" )
    {
        const auto tracks = command.value( "tracks" ).toStringList();
        request( this, accountToken, path + "/item/add", written, {}, playlistBody( tracks ) );
        return;
    }
    if ( op == "remove" )
    {
        const int index = command.value( "index" ).toInt();
        const QString track = command.value( "track" ).toString();
        QUrlQuery query;
        query.addQueryItem( "fetch_metadata", "false" );
        request( this, accountToken, path, [this, accountToken, path, index, track, readTrackId, response, written, done](
            int status, const QJsonDocument& doc ) {
            if ( !response( status ) )
                return;
            const auto items = doc.object().value( "playlist" ).toObject().value( "track" ).toArray();
            if ( index < 0 || index >= items.size() || readTrackId( items.at( index ) ) != track )
            {
                done( { { "error", tr( "The ListenBrainz playlist changed before the track could be removed." ) } } );
                return;
            }
            request( this, accountToken, path + "/item/delete", written, {}, { { "index", index }, { "count", 1 } } );
        }, query );
        return;
    }
    done( { { "error", tr( "Unsupported ListenBrainz playlist operation." ) } } );
}


Account*
ListenBrainzAccountFactory::createAccount( const QString& accountId )
{
    return new ListenBrainzAccount( accountId.isEmpty() ? generateId( factoryId() ) : accountId );
}

QPixmap
ListenBrainzAccountFactory::icon() const
{
    return ImageRegistry::instance()->pixmap( RESPATH "images/listenbrainz-icon.svg", QSize( 48, 48 ) );
}

ListenBrainzAccount::ListenBrainzAccount( const QString& accountId )
    : Account( accountId )
    , m_plugin( new ListenBrainzInfoPlugin(), &QObject::deleteLater )
{
    setAccountFriendlyName( QStringLiteral( "ListenBrainz" ) );
    setTypes( AccountTypes( InfoType | StatusPushType ) );
    auto* info = InfoSystem::InfoSystem::instance();
    m_plugin->setToken( enabled() ? token() : QString() );
    m_plugin->moveToThread( info->workerThread().data() );
    info->addInfoPlugin( m_plugin );
}

ListenBrainzAccount::~ListenBrainzAccount()
{
    updateToken( {} );
    InfoSystem::InfoSystem::instance()->removeInfoPlugin( m_plugin );
}

void
ListenBrainzAccount::authenticate()
{
    updateToken( token() );
    emit connectionStateChanged( token().isEmpty() ? Disconnected : Connected );
}

void
ListenBrainzAccount::deauthenticate()
{
    updateToken( {} );
    emit connectionStateChanged( Disconnected );
}

bool
ListenBrainzAccount::isAuthenticated() const
{
    return enabled() && !token().isEmpty();
}

Account::ConnectionState
ListenBrainzAccount::connectionState() const
{
    return isAuthenticated() ? Connected : Disconnected;
}

AccountConfigWidget*
ListenBrainzAccount::configurationWidget()
{
    if ( !m_widget )
    {
        m_widget = new AccountConfigWidget();
        auto* layout = new QFormLayout( m_widget );
        auto* help = new QLabel( tr( "Copy your user token from <a href=\"https://listenbrainz.org/settings/\">ListenBrainz settings</a>." ), m_widget );
        help->setOpenExternalLinks( true );
        layout->addRow( help );
        m_tokenEdit = new QLineEdit( m_widget );
        m_tokenEdit->setEchoMode( QLineEdit::Password );
        layout->addRow( tr( "User token" ), m_tokenEdit );
        m_signInStatus = new QLabel( m_widget );
        m_signInStatus->setTextFormat( Qt::PlainText );
        m_signInStatus->setWordWrap( true );
        layout->addRow( m_signInStatus );
        auto* signIn = new QPushButton( tr( "Verify and Save Token" ), m_widget );
        connect( signIn, &QPushButton::clicked, this, &ListenBrainzAccount::saveConfig );
        layout->addRow( signIn );
        auto* import = new QPushButton( tr( "Import Playlist…" ), m_widget );
        connect( import, &QPushButton::clicked, this, [this] { importPlaylist( m_widget ); } );
        layout->addRow( import );
    }
    m_tokenEdit->setText( token() );
    m_signInStatus->setText( token().isEmpty() ? tr( "Enter your ListenBrainz token." )
        : tr( "Token saved. Enable the account to sync." ) );
    return m_widget;
}

void
ListenBrainzAccount::saveConfig()
{
    if ( !m_tokenEdit )
        return;
    const QString value = m_tokenEdit->text().trimmed();
    if ( value == token() || ( !value.isEmpty() && value == m_pendingToken ) )
        return;
    m_pendingToken = value;
    if ( value.isEmpty() )
    {
        setCredentials( {} );
        sync();
        updateToken( {} );
        emit connectionStateChanged( connectionState() );
        if ( m_signInStatus )
            m_signInStatus->setText( tr( "Token removed." ) );
        return;
    }
    m_signInStatus->setText( tr( "Verifying your ListenBrainz token…" ) );
    request( this, value, "validate-token", [this, value]( int status, const QJsonDocument& response ) {
        if ( m_pendingToken != value )
            return;
        m_pendingToken.clear();
        const QString user = response.object().value( "user_name" ).toString();
        if ( status != 200 || !response.object().value( "valid" ).toBool() || user.isEmpty() )
        {
            const QString message = status == 0 ? tr( "Could not reach ListenBrainz. Try again." )
                                               : tr( "ListenBrainz could not verify the token. Check it and try again." );
            if ( m_signInStatus && m_widget && m_widget->isVisible() )
                m_signInStatus->setText( message );
            else
                QMessageBox::warning( nullptr, tr( "ListenBrainz" ), message );
            return;
        }
        setCredentials( { { "token", value } } );
        sync();
        updateToken( enabled() ? value : QString() );
        emit connectionStateChanged( connectionState() );
        if ( m_signInStatus )
            m_signInStatus->setText( tr( "Verified for %1." ).arg( user ) );
    } );
}

QPixmap
ListenBrainzAccount::icon() const
{
    return ImageRegistry::instance()->pixmap( RESPATH "images/listenbrainz-icon.svg", QSize( 48, 48 ) );
}

InfoSystem::InfoPluginPtr
ListenBrainzAccount::infoPlugin()
{
    return m_plugin;
}

void
ListenBrainzAccount::updateToken( const QString& value )
{
    auto* plugin = m_plugin.data();
    QMetaObject::invokeMethod( plugin, [plugin, value] { plugin->setToken( value ); }, Qt::QueuedConnection );
}

QString
ListenBrainzAccount::token() const
{
    return credentials().value( "token" ).toString();
}

}
