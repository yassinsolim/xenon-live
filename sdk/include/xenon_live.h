/*
 * xenon_live.h - a client of xenon-live for C11 and everything that can call C.
 *
 * The library speaks the protocol: signing in, sending requests, keeping the
 * WebSocket and a lobby alive, keeping achievements until they are delivered.
 * It opens no connection and has no cryptography but SHA-256: the port lends it
 * an HTTP client, a WebSocket and a P-256 key through `xl_transport`.
 *
 * One thread at a time: every function of one client, and every report of the
 * transport, has to come from the same thread or under one lock. xenon_live.hpp
 * does the locking.
 *
 * Callbacks may call the library, except for xl_client_destroy. Whatever a
 * callback is given is gone when it returns.
 */
#ifndef XENON_LIVE_H
#define XENON_LIVE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define XL_VERSION "0.2.0"

/* Sizes of texts, with the terminating zero. Texts are UTF-8. */
#define XL_XUID_TEXT 17
#define XL_CODE_TEXT 10
#define XL_ID_TEXT 33
#define XL_GAMERTAG_TEXT 16
#define XL_NAME_TEXT 129
#define XL_MOTTO_TEXT 257
#define XL_BIO_TEXT 1025
#define XL_DESCRIPTION_TEXT 1025
#define XL_MESSAGE_TEXT 1025
#define XL_PRESENCE_TEXT 257
#define XL_BOARD_TEXT 65
#define XL_STATS_TEXT 513
#define XL_TOKEN_TEXT 513

#define XL_SESSION_SIZE 60
#define XL_PUBLIC_KEY_SIZE 65
#define XL_SIGNATURE_MAX 72
#define XL_PENDING_MAX 64
#define XL_UNLOCK_QUEUE_MAX 256
#define XL_BATCH_MAX 32
#define XL_SAVE_MAX (2u << 20)

typedef enum xl_result {
    XL_OK = 0,
    XL_ERR_ARGUMENT,  /* refused before anything was sent */
    XL_ERR_MEMORY,
    XL_ERR_BUSY,      /* too many requests wait, or the unlock queue is full */
    XL_ERR_TRANSPORT, /* no answer */
    XL_ERR_REFUSED,   /* the server answered with an error: see `status` and `code` */
    XL_ERR_PROTOCOL,  /* an answer that is none */
    XL_ERR_SIGN,      /* the transport could not sign */
    XL_ERR_CANCELED   /* the client was stopped or destroyed */
} xl_result;

const char *xl_result_name(xl_result result);

/* ---- JSON ----
 *
 * A value inside a text that has been checked. Reading one allocates nothing.
 * What has no typed reader below, such as fields of a later server, is read
 * with these.
 */

typedef struct xl_json {
    const char *data; /* NULL: there is no such value */
    size_t size;
} xl_json;

/* The value `text` is, or none if it is not JSON or nested deeper than 32. */
xl_json xl_json_check(const char *text, size_t size);
xl_json xl_json_get(xl_json object, const char *name);
/* The next element of an array. `*at` starts at 0. */
bool xl_json_next(xl_json array, size_t *at, xl_json *element);
bool xl_json_is_null(xl_json value); /* also when there is none */
bool xl_json_bool(xl_json value, bool otherwise);
int64_t xl_json_int(xl_json value, int64_t otherwise);
double xl_json_number(xl_json value, double otherwise);
/* Copies a string, cut between characters if it has to be. False if it is not one or was cut. */
bool xl_json_text(xl_json value, char *out, size_t capacity);
bool xl_json_is(xl_json value, const char *text);

/* ---- identifiers ---- */

void xl_xuid_text(uint64_t xuid, char out[XL_XUID_TEXT]);
bool xl_xuid_parse(const char *text, uint64_t *xuid);
/* The XUID a key gets when it signs in for the first time. */
uint64_t xl_xuid_of_key(const uint8_t public_key[XL_PUBLIC_KEY_SIZE]);
/* The friend code a key gets unless another player has it: `attempt` counts those. */
void xl_friend_code_of_key(const uint8_t public_key[XL_PUBLIC_KEY_SIZE], uint32_t attempt, char out[XL_CODE_TEXT]);
/* What a player typed, as XXXX-YYYY: case, spaces and dashes do not matter, O is 0, I and L are 1. */
bool xl_code_normalize(const char *typed, char out[XL_CODE_TEXT]);
void xl_sha256(const void *data, size_t size, uint8_t out[32]);
void xl_hex(const void *data, size_t size, char *out /* 2 * size + 1 */);
bool xl_unhex(const char *text, void *out, size_t size);

/* ---- the transport ---- */

typedef struct xl_client xl_client;

/* The texts are good until xl_http_complete returns. */
typedef struct xl_http_request {
    const char *method;
    const char *url;
    const char *authorization; /* the header's value, or NULL */
    const char *body;          /* of type application/json, or NULL */
    size_t body_size;
} xl_http_request;

typedef struct xl_transport {
    void *user;

    /* Starts a request. Once true is returned, xl_http_complete has to be called for `id` exactly
     * once: later or from within http_send. False: it could not be started. Do not follow
     * redirects, and give up after some 30 seconds. */
    bool (*http_send)(void *user, xl_client *client, uint32_t id, const xl_http_request *request);

    /* Opens the only WebSocket there is, with `authorization` as the header's value. Reports with
     * xl_ws_message and xl_ws_closed, the latter also when it could not be opened. All three
     * may be NULL: then there are no pushes, and the player is not online to others. */
    bool (*ws_open)(void *user, xl_client *client, const char *url, const char *authorization);
    bool (*ws_send)(void *user, const char *text, size_t size);
    /* Closes it. What it reports afterwards must not reach the client. */
    void (*ws_close)(void *user);

    /* Signs with the player's P-256 key, ECDSA with SHA-256 of `message`: 64 bytes r and s, or DER. */
    bool (*sign)(void *user, const void *message, size_t size, uint8_t signature[XL_SIGNATURE_MAX],
                 size_t *signature_size);

    /* Unix time in milliseconds. NULL: that of the C library. */
    uint64_t (*now_ms)(void *user);

    /* Keeps the achievements that are not delivered yet over a restart. Both may be NULL.
     * `load` returns how many bytes it read, at most `capacity`. */
    void (*queue_save)(void *user, const void *data, size_t size);
    size_t (*queue_load)(void *user, void *data, size_t capacity);
} xl_transport;

/* `status` 0: there was no answer. The body is copied where it is needed. */
void xl_http_complete(xl_client *client, uint32_t id, int status, const char *body, size_t body_size);
void xl_ws_message(xl_client *client, const char *text, size_t size);
/* `http_status` of a refused upgrade, otherwise 0. */
void xl_ws_closed(xl_client *client, int http_status);

/* ---- events ---- */

typedef enum xl_event_type {
    XL_EVENT_SIGNED_IN,       /* json: xuid, gamertag, friend_code, new */
    XL_EVENT_SIGN_IN_FAILED,  /* result, code; `final` when it is no use to try again */
    XL_EVENT_CONNECTED,       /* json: the hello frame with friends, requests, party and invites */
    XL_EVENT_DISCONNECTED,
    XL_EVENT_PRESENCE,        /* json.player */
    XL_EVENT_FRIEND_REQUEST,  /* json.from */
    XL_EVENT_FRIEND_ADDED,    /* json.friend */
    XL_EVENT_FRIEND_REMOVED,  /* json.xuid */
    XL_EVENT_INVITE,          /* json.invite */
    XL_EVENT_PARTY,           /* json: event, xuid, party */
    XL_EVENT_PARTY_LEFT,      /* json: party_id, reason */
    XL_EVENT_ACHIEVEMENT,     /* json: unlocked[], gamerscore. What a toast is made of */
    XL_EVENT_MESSAGE,         /* json.message */
    XL_EVENT_SERVER_ERROR,    /* json: code, message, about the last presence */
    XL_EVENT_OTHER,           /* a frame of a later server */
    XL_EVENT_UNLOCKS_DELIVERED, /* json: results[], gamerscore */
    XL_EVENT_UNLOCKS_REFUSED, /* code. A whole batch that will never be accepted was dropped */
    XL_EVENT_LOBBY_LOST       /* the lobby xl_open_lobby opened is no more */
} xl_event_type;

typedef struct xl_event {
    xl_event_type type;
    xl_json json;
    xl_result result;
    const char *code; /* never NULL */
    bool final;
} xl_event;

typedef struct xl_response {
    xl_result result;
    int status;
    const char *code;    /* the server's error code, or "" */
    const char *message; /* and its message in English, or "" */
    xl_json json;        /* none for 204 and errors */
} xl_response;

/* Called exactly once for each function that took it and returned XL_OK; possibly before it returned. */
typedef void (*xl_callback)(void *user, const xl_response *response);

/* ---- the client ---- */

typedef struct xl_config {
    const char *url;      /* "https://example.org/social": what /v1 is appended to */
    const char *audience; /* the server's XENON_LIVE_AUDIENCE */
    uint8_t public_key[XL_PUBLIC_KEY_SIZE]; /* uncompressed: 04, X, Y */
    void (*on_event)(void *user, const xl_event *event); /* may be NULL */
    void *event_user;
} xl_config;

xl_result xl_client_create(const xl_config *config, const xl_transport *transport, xl_client **client);
/* Completes what is pending with XL_ERR_CANCELED. The transport has to be done with every request before. */
void xl_client_destroy(xl_client *client);

/* Signs in and stays signed in. Requests made earlier are sent once that is done. */
void xl_client_start(xl_client *client);
/* Says goodbye: closes the WebSocket, forgets the token and cancels what is pending. The unlock
 * queue stays. Requests made while stopped wait for the next start. */
void xl_client_stop(xl_client *client);
/* Does what is due: retries, renewals, the lobby's sign of life. Call it once a frame or a few times a second. */
void xl_client_poll(xl_client *client);

bool xl_client_signed_in(const xl_client *client);
bool xl_client_connected(const xl_client *client);
/* 0 and "" until the first sign-in. The account's, not the key's: a linked device has another's. */
uint64_t xl_client_xuid(const xl_client *client);
const char *xl_client_gamertag(const xl_client *client);
const char *xl_client_friend_code(const xl_client *client);

/* Any request: `path` starts with /v1. `body` is JSON or NULL. */
xl_result xl_request(xl_client *client, const char *method, const char *path, const char *body, xl_callback callback,
                     void *user);

/* ---- profiles ---- */

typedef struct xl_presence {
    uint32_t title_id;
    uint32_t network_version;
    const char *state;         /* "menus", "lobby" or "in_match" */
    const char *rich_presence; /* NULL: none */
    bool joinable;             /* needs a session */
    const uint8_t *session;    /* XL_SESSION_SIZE bytes of XSESSION_INFO, or NULL */
} xl_presence;

/* Remembered and sent again after each reconnect. */
xl_result xl_set_presence(xl_client *client, const xl_presence *presence);

typedef struct xl_profile_change {
    const char *gamertag; /* NULL: as it is */
    const char *motto;
    const char *bio;
    const char *zone;       /* "recreation", "pro", "underground", "family" */
    const char *appearance; /* "online", "away", "busy", "appear_offline" */
    int avatar_id;          /* 0 to 255, or -1: as it is */
} xl_profile_change;

/* `who` in the following: 16 digits of a XUID or a friend code; NULL for the player. */
xl_result xl_get_profile(xl_client *client, const char *who, xl_callback callback, void *user);
xl_result xl_change_profile(xl_client *client, const xl_profile_change *change, xl_callback callback, void *user);

/* ---- friends, invitations and parties ---- */

xl_result xl_get_friends(xl_client *client, xl_callback callback, void *user);
xl_result xl_request_friend(xl_client *client, const char *who, xl_callback callback, void *user);
xl_result xl_accept_friend(xl_client *client, uint64_t xuid, xl_callback callback, void *user);
xl_result xl_decline_friend(xl_client *client, uint64_t xuid, xl_callback callback, void *user);
xl_result xl_remove_friend(xl_client *client, uint64_t xuid, xl_callback callback, void *user);
xl_result xl_block(xl_client *client, uint64_t xuid, xl_callback callback, void *user);
xl_result xl_unblock(xl_client *client, uint64_t xuid, xl_callback callback, void *user);

xl_result xl_invite_to_game(xl_client *client, const uint64_t *xuids, size_t count, uint32_t title_id,
                            uint32_t network_version, const uint8_t session[XL_SESSION_SIZE], xl_callback callback,
                            void *user);
xl_result xl_invite_to_party(xl_client *client, const uint64_t *xuids, size_t count, xl_callback callback, void *user);
xl_result xl_dismiss_invite(xl_client *client, const char *invite_id, xl_callback callback, void *user);

xl_result xl_create_party(xl_client *client, bool open, xl_callback callback, void *user);
xl_result xl_get_party(xl_client *client, const char *party_id, xl_callback callback, void *user);
xl_result xl_open_party(xl_client *client, const char *party_id, bool open, xl_callback callback, void *user);
xl_result xl_join_party(xl_client *client, const char *party_id, xl_callback callback, void *user);
xl_result xl_leave_party(xl_client *client, const char *party_id, xl_callback callback, void *user);
xl_result xl_kick_from_party(xl_client *client, const char *party_id, uint64_t xuid, xl_callback callback, void *user);
xl_result xl_promote_in_party(xl_client *client, const char *party_id, uint64_t xuid, xl_callback callback,
                              void *user);
/* `session` NULL: the party follows nobody any more. */
xl_result xl_set_party_session(xl_client *client, const char *party_id, uint32_t title_id, uint32_t network_version,
                               bool find_game, const uint8_t *session, xl_callback callback, void *user);

/* ---- achievements ---- */

/* Kept until the server has it, with the time it happened: works offline and over a restart. The
 * gamerscore counts only if the server has no manifest of the title. Unlocking twice is harmless. */
xl_result xl_unlock(xl_client *client, uint32_t title_id, uint32_t achievement_id, uint32_t gamerscore);
size_t xl_unlocks_waiting(const xl_client *client);

xl_result xl_get_achievements(xl_client *client, uint32_t title_id, const char *who, xl_callback callback, void *user);
xl_result xl_compare_achievements(xl_client *client, uint32_t title_id, const char *who, xl_callback callback,
                                  void *user);

/* ---- leaderboards ---- */

/* `mode`: "best_high", "best_low", "replace" or "increment"; NULL: the leaderboard's own.
 * `stats`: a JSON object of at most 512 bytes, or NULL. */
xl_result xl_submit_score(xl_client *client, uint32_t title_id, const char *board, int64_t score, const char *mode,
                          const char *stats, xl_callback callback, void *user);
/* `scope`: "global", "friends" or "around". */
xl_result xl_get_leaderboard(xl_client *client, uint32_t title_id, const char *board, const char *scope,
                             uint32_t limit, uint32_t offset, xl_callback callback, void *user);
/* The rows of up to 32 players, with their global ranks. */
xl_result xl_get_standings(xl_client *client, uint32_t title_id, const char *board, const uint64_t *xuids,
                           size_t count, xl_callback callback, void *user);

/* ---- lobbies ---- */

typedef struct xl_lobby_options {
    uint32_t title_id;
    uint32_t network_version;
    const char *mode; /* these four may be NULL */
    const char *map;
    const char *region;
    const char *label;
    uint32_t players;
    uint32_t max_players;
    bool closed;    /* listed, but not to be joined */
    bool unlisted;  /* for those who have its code */
    const uint8_t *session; /* XL_SESSION_SIZE bytes, or NULL and: */
    const char *join_token; /* whatever the port's network layer joins with */
} xl_lobby_options;

/* Takes the place of the lobby before. Kept alive until xl_close_lobby. Until its answer is there,
 * all three of these are XL_ERR_BUSY. */
xl_result xl_open_lobby(xl_client *client, const xl_lobby_options *options, xl_callback callback, void *user);
/* The lobby as it is now; the title and the network version stay. */
xl_result xl_update_lobby(xl_client *client, const xl_lobby_options *options, xl_callback callback, void *user);
xl_result xl_close_lobby(xl_client *client, xl_callback callback, void *user);
/* The id of the open lobby, or "". */
const char *xl_client_lobby(const xl_client *client);

typedef struct xl_lobby_filter {
    uint32_t title_id;        /* 0: any */
    int64_t network_version;  /* -1: any */
    const char *mode;         /* NULL: any */
    const char *region;
    bool joinable;            /* only those that can be joined */
} xl_lobby_filter;

xl_result xl_find_lobbies(xl_client *client, const xl_lobby_filter *filter, xl_callback callback, void *user);
xl_result xl_get_lobby(xl_client *client, const char *lobby_code, xl_callback callback, void *user);

/* ---- recent players and messages ---- */

xl_result xl_report_met(xl_client *client, uint32_t title_id, const uint64_t *xuids, size_t count,
                        xl_callback callback, void *user);
xl_result xl_get_recent_players(xl_client *client, xl_callback callback, void *user);
xl_result xl_send_message(xl_client *client, uint64_t to, const char *text, xl_callback callback, void *user);
xl_result xl_get_messages(xl_client *client, xl_callback callback, void *user);
xl_result xl_read_message(xl_client *client, const char *message_id, xl_callback callback, void *user);
xl_result xl_delete_message(xl_client *client, const char *message_id, xl_callback callback, void *user);

/* ---- devices ---- */

xl_result xl_get_link_code(xl_client *client, xl_callback callback, void *user);
/* Makes this device's key one of the account that showed `code`, and signs in to it. Before
 * xl_client_start: a key that has signed in has an account of its own. */
xl_result xl_claim_device(xl_client *client, const char *code, const char *label, xl_callback callback, void *user);
xl_result xl_get_devices(xl_client *client, xl_callback callback, void *user);
/* `even_the_last`: then nobody can sign in to the account ever again. */
xl_result xl_revoke_device(xl_client *client, int64_t key_id, bool even_the_last, xl_callback callback, void *user);

/* ---- saves ---- */

/* `data` is ciphertext, `nonce` (12 to 24 bytes) what it was encrypted with: the server is not to
 * be able to read it. `if_version`: the version this one follows, 0 for a new slot, -1 to
 * overwrite whatever is there. */
xl_result xl_put_save(xl_client *client, uint32_t title_id, const char *slot, const void *data, size_t size,
                      const uint8_t *nonce, size_t nonce_size, int64_t if_version, xl_callback callback, void *user);
xl_result xl_get_save(xl_client *client, uint32_t title_id, const char *slot, xl_callback callback, void *user);
xl_result xl_get_saves(xl_client *client, xl_callback callback, void *user);
xl_result xl_delete_save(xl_client *client, uint32_t title_id, const char *slot, xl_callback callback, void *user);

/* ---- typed answers ----
 *
 * Each reads one JSON object, e.g. `xl_read_player(xl_json_get(event->json, "player"), &player)`,
 * and is false if it is not one of that kind.
 */

typedef struct xl_player {
    uint64_t xuid;
    char gamertag[XL_GAMERTAG_TEXT];
    char friend_code[XL_CODE_TEXT];
    bool online;
    char status[8]; /* "online", "away", "busy", "offline" */
    uint32_t avatar_id;
    bool playing; /* whether the rest says something */
    uint32_t title_id;
    uint32_t network_version;
    char state[9];
    char rich_presence[XL_PRESENCE_TEXT];
    bool joinable; /* then there is a session, which nobody has checked */
    uint8_t session[XL_SESSION_SIZE];
} xl_player;

/* Also of a User, who has no presence. */
bool xl_read_player(xl_json json, xl_player *player);

typedef struct xl_profile {
    xl_player player;
    char motto[XL_MOTTO_TEXT];
    char bio[XL_BIO_TEXT];
    char zone[12];
    char appearance[16]; /* "" on another's card */
    int64_t created_at;  /* 0: before the server kept it */
    int64_t gamerscore;
    bool is_friend;
    size_t games; /* of recent_games in the JSON */
} xl_profile;

bool xl_read_profile(xl_json json, xl_profile *profile);

typedef struct xl_recent_game {
    uint32_t title_id;
    char title_name[XL_NAME_TEXT];
    int64_t last_played_at; /* 0: unknown */
    uint32_t unlocked;
    int64_t gamerscore;
} xl_recent_game;

bool xl_read_recent_game(xl_json json, xl_recent_game *game);

typedef struct xl_achievement {
    uint32_t id;
    char name[XL_NAME_TEXT]; /* "" if it is a secret */
    char description[XL_DESCRIPTION_TEXT];
    uint32_t gamerscore;
    bool secret;
    double rarity; /* percent of the title's players */
    int64_t unlocked_at; /* 0: not yet */
} xl_achievement;

/* An element of `achievements` or of an achievement event's `unlocked`. */
bool xl_read_achievement(xl_json json, xl_achievement *achievement);

typedef struct xl_score {
    int64_t rank;
    uint64_t xuid;
    char gamertag[XL_GAMERTAG_TEXT];
    char friend_code[XL_CODE_TEXT];
    uint32_t avatar_id;
    int64_t score;
    int64_t updated_at;
    char stats[XL_STATS_TEXT]; /* a JSON object, or "" */
} xl_score;

bool xl_read_score(xl_json json, xl_score *score);

typedef struct xl_lobby {
    char id[XL_ID_TEXT];
    char code[XL_CODE_TEXT];
    uint64_t host;
    char host_gamertag[XL_GAMERTAG_TEXT];
    uint32_t title_id;
    char title_name[XL_NAME_TEXT];
    uint32_t network_version;
    char mode[129];
    char map[257];
    char region[65];
    char label[257];
    uint32_t players;
    uint32_t max_players;
    bool joinable;
    bool unlisted;
    bool has_session;
    uint8_t session[XL_SESSION_SIZE]; /* another client's: check it before using it */
    char join_token[XL_TOKEN_TEXT];
} xl_lobby;

bool xl_read_lobby(xl_json json, xl_lobby *lobby);

typedef struct xl_invite {
    char id[XL_ID_TEXT];
    uint64_t from;
    char from_gamertag[XL_GAMERTAG_TEXT];
    bool to_game; /* otherwise to a party */
    uint32_t title_id;
    uint32_t network_version;
    uint8_t session[XL_SESSION_SIZE];
    char party_id[XL_ID_TEXT];
} xl_invite;

bool xl_read_invite(xl_json json, xl_invite *invite);

typedef struct xl_message {
    char id[XL_ID_TEXT];
    uint64_t from;
    char from_gamertag[XL_GAMERTAG_TEXT];
    char text[XL_MESSAGE_TEXT];
    int64_t sent_at;
    bool read;
} xl_message;

bool xl_read_message_view(xl_json json, xl_message *message);

typedef struct xl_save {
    uint32_t title_id;
    char slot[XL_BOARD_TEXT];
    int64_t version;
    size_t size;
    int64_t updated_at;
    uint8_t nonce[24];
    size_t nonce_size;
    uint8_t sha256[32];
} xl_save;

bool xl_read_save(xl_json json, xl_save *save);
/* The ciphertext of xl_get_save's answer; checked against its hash. `*size` is the room in `out`, then what was
 * written. */
bool xl_read_save_data(xl_json json, void *out, size_t *size);

#ifdef __cplusplus
}
#endif

#endif
