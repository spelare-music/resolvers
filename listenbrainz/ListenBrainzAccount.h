#pragma once

#include "accounts/Account.h"

#include <QPointer>
#include <functional>

class QLineEdit;
class QLabel;
class QWidget;

namespace Tomahawk::Accounts
{

class ListenBrainzInfoPlugin;

class DLLEXPORT ListenBrainzAccountFactory : public AccountFactory
{
    Q_OBJECT
public:
    Account* createAccount( const QString& accountId = QString() ) override;
    QString description() const override { return tr( "Sync Now Playing, listens, loves, and playlists with ListenBrainz" ); }
    QString factoryId() const override { return QStringLiteral( "listenbrainzaccount" ); }
    QString prettyName() const override { return QStringLiteral( "ListenBrainz" ); }
    AccountTypes types() const override { return AccountTypes( InfoType | StatusPushType ); }
    bool isUnique() const override { return true; }
    QPixmap icon() const override;
};

class DLLEXPORT ListenBrainzAccount : public Account
{
    Q_OBJECT
public:
    static ListenBrainzAccount* activeAccount();
    static QString playlistIdFromUrl( const QUrl& url );
    static QString playlistTrackHintPrefix();
    QString legacyPlaylistId( const QString& guid ) const;
    void playlistSyncRequest( const QVariantMap& command, const std::function<void( QVariantMap )>& done );
    void importPlaylist( QWidget* parent );

    explicit ListenBrainzAccount( const QString& accountId );
    ~ListenBrainzAccount() override;

    void authenticate() override;
    void deauthenticate() override;
    bool isAuthenticated() const override;
    ConnectionState connectionState() const override;
    AccountConfigWidget* configurationWidget() override;
    void saveConfig() override;
    QPixmap icon() const override;
    QWidget* aclWidget() override { return nullptr; }
    SipPlugin* sipPlugin( bool ) override { return nullptr; }
    InfoSystem::InfoPluginPtr infoPlugin() override;

private:
    void updateToken( const QString& token );
    QString token() const;

    QSharedPointer< ListenBrainzInfoPlugin > m_plugin;
    QPointer< AccountConfigWidget > m_widget;
    QPointer< QLineEdit > m_tokenEdit;
    QPointer< QLabel > m_signInStatus;
    QString m_pendingToken;
};

}
