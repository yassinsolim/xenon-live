# Adding xenon-live to a port

For authors of Xbox 360 recompilations and homebrew ports. You need a server (see [Hosting it](../README.md#hosting-it), or run one on your PC) and a port that builds.

**In a hurry?** [Five minutes](#five-minutes-from-nothing-to-an-achievement) get a server and an achievement going. The rest explains it.

1. [How it fits together](#1-how-it-fits-together)
2. [Pick your platform](#2-pick-your-platform): [PC](#windows-linux-and-macos), [Android](#android), [Switch](#nintendo-switch), [iOS and macOS](#ios-and-macos), [your own transport](#a-transport-of-your-own)
3. [Use it in the game](#3-use-it-in-the-game)
4. [XenonRecomp: let the game's own calls do it](#4-xenonrecomp-let-the-games-own-calls-do-it)
5. [Describe your game to the server](#5-describe-your-game-to-the-server)
6. [Before you release](#6-before-you-release)

## Five minutes: from nothing to an achievement

**1. A server on your PC**, with its web pages:

```bash
git clone https://github.com/yassinsolim/xenon-live && cd xenon-live
XENON_LIVE_AUDIENCE=localhost XENON_LIVE_PUBLIC_WEB=1 docker compose up -d --build
curl -fsS http://127.0.0.1:3078/health
```

In PowerShell, set the variables first: `$env:XENON_LIVE_AUDIENCE="localhost"; $env:XENON_LIVE_PUBLIC_WEB="1"`. For a phone or a console to reach it, it needs [a host name and TLS](../README.md#hosting-it).

**2. A client in your game.** Take your platform's: [PC](#windows-linux-and-macos), [Android](#android), [Switch](#nintendo-switch), [iOS and macOS](#ios-and-macos).

**3. What the game has to say.** In a XenonRecomp port, [the bridge](#4-xenonrecomp-let-the-games-own-calls-do-it) takes it from the game's own XAM calls. Anywhere else, or for what the game never had, it is a call each:

| | C++ | In the protocol |
|---|---|---|
| Profile | `client.profile(done);` | `GET /v1/profile` |
| Achievement | `client.unlock(TITLE, 1);` | `POST /v1/achievements/unlock` |
| Leaderboard | `client.submit_score(TITLE, "lap.harbor", 83'214, "", "", done);` | `POST /v1/leaderboards/{title_id}/{board_id}` |
| Lobby | `client.open_lobby(options, done);` | `POST /v1/lobbies` |
| Cloud save | `client.put_save(TITLE, "slot1", data, nonce, version, done);` | `PUT /v1/saves/{title_id}/{slot}` |

**4. Look at it.** Start the game, unlock something, and open <http://127.0.0.1:3078/> with the friend code that the client got when it signed in.

## 1. How it fits together

```
 your game ──▶ xenon_live::Client ──▶ transport ──▶ HTTPS and a WebSocket ──▶ server
                 the protocol          HTTP, WebSocket, the key
               (sdk/src/xenon_live.c)  (sdk/examples/…, or yours)
```

- The **client** has no dependencies and starts no threads. It signs in, reconnects, and keeps unlocked achievements until the server has them.
- The **transport** is what differs between platforms. The examples are complete; take the one for your platform as it is.
- **Two values must match the server:** its URL, and its *audience*, the host name in the server's `XENON_LIVE_AUDIENCE`. With the wrong audience every sign-in is refused.
- **`title_id`** is the title ID of the original game. **`network_version`** is a number of yours: raise it whenever two builds could no longer play together.

Get the SDK as a submodule, or copy the folder `sdk`:

```bash
git submodule add https://github.com/yassinsolim/xenon-live
```

```cmake
add_subdirectory(xenon-live/sdk)
target_link_libraries(my_game PRIVATE xenon_live::xenon_live)
```

Without CMake, compile `sdk/src/xenon_live.c` and add `sdk/include` to the include path. `xenon_live.h` is C11, `xenon_live.hpp` is C++20.

## 2. Pick your platform

### Windows, Linux and macOS

Files: [`sdk/examples/desktop`](../sdk/examples/desktop) and [`sdk/examples/common`](../sdk/examples/common). Needs libcurl 7.68 and OpenSSL 3.0 or newer (`apt install libcurl4-openssl-dev`, `brew install openssl@3`, `vcpkg install curl openssl`).

```cmake
set(XENON_LIVE_DESKTOP_EXAMPLE ON)
add_subdirectory(xenon-live/sdk)
target_link_libraries(my_game PRIVATE xenon_live_desktop)
```

```cpp
#include "curl_transport.hpp"

std::filesystem::create_directories(folder); // where the port keeps its settings
const example::PlayerKey key(folder / "player.pem");
example::Transport transport(key, folder);
xenon_live::Client client({url, audience, key.public_key()}, transport, on_event);
client.start();

while (running) {
    transport.pump(client);
    client.poll();
    // the frame
}
```

The transport must outlive the client: declare it first. Try it without your game with `xenon_live_demo <url> <audience>`.

### Android

There are two ways, and a game takes one of them: two clients would sign in twice.

- **The C++ client**, for a game that is native code and for the [XenonRecomp bridge](#4-xenonrecomp-let-the-games-own-calls-do-it): the steps below.
- **The Kotlin client**, if the menus are Android's or the game is in Kotlin: [next section](#android-in-kotlin).

Files: [`sdk/examples/android`](../sdk/examples/android). The key is in the Android Keystore; HTTP and the WebSocket are OkHttp's.

1. In the `CMakeLists.txt` of the native code:

   ```cmake
   add_subdirectory(xenon-live/sdk/examples/android xenon_live)
   target_link_libraries(my_game PRIVATE xenon_live_android)
   ```

2. Put `XenonLivePlatform.kt` with the app's Kotlin sources, in the package `org.xenonlive.sdk`, and add OkHttp and the permission:

   ```kotlin
   implementation("com.squareup.okhttp3:okhttp:4.12.0")
   ```

   ```xml
   <uses-permission android:name="android.permission.INTERNET" />
   ```

3. Have the activity make an `XenonLivePlatform` and hand it over, once the game's library is loaded:

   ```kotlin
   private external fun nativeSetPlatform(platform: XenonLivePlatform)

   override fun onCreate(savedInstanceState: Bundle?) {
       super.onCreate(savedInstanceState)
       nativeSetPlatform(XenonLivePlatform())
   }
   ```

   Keep it on the native side with `NewGlobalRef`, since a local reference is gone when the call returns.

4. On the thread of the game:

   ```cpp
   #include "android_transport.hpp"

   xenon_live::AndroidTransport transport(env, platform, folder); // folder: the app's internal storage
   xenon_live::Client client({url, audience, transport.public_key()}, transport, on_event);
   client.start();
   // each frame: transport.pump(client); client.poll();
   ```

If the app is minified, keep the class and its native methods: `-keep class org.xenonlive.sdk.** { *; }`.

A Keystore key does not leave the device and goes when the app is uninstalled. Offer [linking a device](#the-same-account-on-another-device), so that players do not lose their account with it.

#### Android, in Kotlin

[`sdk/kotlin`](../sdk/kotlin) is a client of its own, with OkHttp as its only dependency. Android 8 (API 26) or newer.

1. Compile its sources with the app's:

   ```kotlin
   android {
       sourceSets["main"].kotlin.srcDirs(
           "../xenon-live/sdk/kotlin/src/main/kotlin",
           "../xenon-live/sdk/kotlin/src/android/kotlin", // the key in the Keystore
       )
   }
   dependencies {
       implementation("com.squareup.okhttp3:okhttp:4.12.0")
   }
   ```

   The app needs the permission `android.permission.INTERNET`.

2. In the activity:

   ```kotlin
   val live = XenonLiveClient(url, audience, KeystoreKey(), filesDir, mainExecutor) { event -> // mainExecutor: API 28
       if (event is XenonLiveEvent.AchievementsUnlocked) event.unlocked.forEach(::showToast)
   }
   live.start()
   live.unlock(TITLE, 1) // kept until the server has it
   ```

   `start`, `unlock`, `setPresence` and `close` return at once. The others, such as `live.friends()` or `live.leaderboard(TITLE, "lap.harbor")`, wait for the answer and throw an `IOException`: call them on another thread.

3. For the game's native code, add [`sdk/kotlin/jni`](../sdk/kotlin/jni) with `add_subdirectory`, link `xenon_live_jni`, and make a `NativeBridge(live)` once the library is loaded. [`xenon_live_jni.h`](../sdk/kotlin/jni/xenon_live_jni.h) has the calls for unlocks, scores, presence and the server's frames.

Cloud saves are encrypted by `SaveCipher`, in the same format as the other SDKs.

### Nintendo Switch

Files: [`sdk/switch`](../sdk/switch). Needs devkitPro with `switch-dev`, `switch-curl` and `switch-mbedtls`. HTTP and the WebSocket are libcurl's, the key is mbedTLS's, in a file on the SD card.

1. In the port's `CMakeLists.txt`:

   ```cmake
   add_subdirectory(xenon-live/sdk/switch xenon_live)
   target_link_libraries(my_game PRIVATE xenon_live::nx)
   ```

2. On the thread of the game:

   ```cpp
   #include "xenon_live_nx.hpp"

   xenon_live::nx::Live live({url, audience, "sdmc:/switch/my-game"}, on_event);
   live.client().unlock(TITLE, 1);
   // each frame: live.update();
   ```

It starts the sockets, unless the port did, and signs in as soon as the console is on the internet. In airplane mode, unlocks wait on the SD card.

[`sdk/examples/switch`](../sdk/examples/switch) is a whole program:

```bash
cmake -S sdk/examples/switch -B build -DCMAKE_TOOLCHAIN_FILE=$DEVKITPRO/cmake/Switch.cmake \
  -DXENON_LIVE_URL=https://social.example.com/social -DXENON_LIVE_AUDIENCE=social.example.com
cmake --build build   # xenon_live_switch.nro
```

Run it with full memory, by holding R while a game starts, rather than from the album applet.

### iOS and macOS

A Swift package: iOS 15 or macOS 12, and nothing else. The key is in the Secure Enclave; HTTP and the WebSocket are `URLSession`'s.

1. In Xcode, **File > Add Package Dependencies** with `https://github.com/yassinsolim/xenon-live`, or in a `Package.swift`:

   ```swift
   .package(url: "https://github.com/yassinsolim/xenon-live", branch: "main")
   // and in the target: .product(name: "XenonLive", package: "xenon-live")
   ```

2. On the main thread:

   ```swift
   import XenonLive

   let live = try XenonLiveClient(url: "https://social.example.com/social", audience: "social.example.com")
   let toasts = AchievementToasts()
   live.onEvent = { event in
       if case .achievements(let unlocks) = event { toasts.show(unlocks) }
   }
   live.start()

   try live.unlock(title: 0x58455042, achievement: 1)
   let friends = try await live.friends().friends
   let card = try await live.gamerCard(of: "7K3Q-M0X1")

   live.poll()    // once a frame, or from a timer
   live.close()   // when done with it
   ```

3. In SwiftUI, `GameView().achievementToasts(toasts)` shows "Achievement unlocked" over the game.

Saves are encrypted for you: `putSave` and `save` take a `SaveCipher`, whose key `SaveCipher.load()` keeps in the keychain. `live.client` is the `xl_client *` for the functions of `xenon_live.h` that have none in Swift. A game in C++ can also take the C++ client and write the transport in Objective-C++.

### A transport of your own

Implement `xenon_live::Transport`, or fill in `xl_transport` in C. The rules:

- **HTTP:** answer each request exactly once, with `http_complete(id, status, body)`, and with status 0 if there was no answer. Do not follow redirects. Give up after about 30 seconds.
- **WebSocket:** send the `Authorization` header with the handshake. Answer pings. Treat a socket that was silent for 90 seconds as closed: that is how a phone notices that it changed networks. After `ws_close`, nothing of the old socket may reach the client.
- **Signing:** ECDSA with P-256 over the SHA-256 of the message, as `r || s` in 64 bytes or in DER. The public key is `04 || X || Y`.
- **Threads:** answers may come from any thread. It is simpler to collect them and hand them over from the game's loop, as the examples do in `pump`; then callbacks run there too.
- **The queue:** `save_queue` and `load_queue` keep unlocked achievements over a restart. Without them, what was unlocked offline is lost when the game is closed.

A port without WebSockets can leave them out in the C API. It then gets no events, and friends do not see the player online.

## 3. Use it in the game

Calls return at once and answer in a callback. `Result` is true if it worked; otherwise `code` and `message` say why.

```cpp
client.friends([](const xenon_live::Result<xenon_live::Friends>& result) {
    if (!result) {
        std::printf("%s: %s\n", result.code.c_str(), result.message.c_str());
    }
});
```

### Presence

Tell the server where the player is whenever that changes. It is remembered and sent again after a reconnect.

```cpp
client.set_presence({TITLE, NETWORK_VERSION, "menus", "In the menus", false, nullptr});
client.set_presence({TITLE, NETWORK_VERSION, "in_match", "Lap 2 of 3", true, session}); // friends can join
```

`session` is the 60 bytes of the title's `XSESSION_INFO`.

### Achievements

```cpp
client.unlock(TITLE, 1);
```

Works offline and may be repeated. Show the notification on `XL_EVENT_ACHIEVEMENT`, which has the name and the Gamerscore. If the server does not have a [manifest](../examples/titles/README.md) of your game, pass the Gamerscore as the third argument.

### Leaderboards

```cpp
client.submit_score(TITLE, "lap.harbor", 83'214, "best_low", R"({"car":7})", done);
client.leaderboard(TITLE, "lap.harbor", "friends", 25, 0, done); // or "global", "around"
```

Scores are whole numbers: send milliseconds, not seconds. An empty mode takes the leaderboard's own. Scores are not kept while offline, so send the player's best one again after signing in.

### Lobbies

```cpp
xenon_live::LobbyOptions lobby{};
lobby.title_id = TITLE;
lobby.network_version = NETWORK_VERSION;
lobby.mode = "race";
lobby.map = "harbor";
lobby.players = 1;
lobby.max_players = 8;
lobby.join_token = room.c_str(); // whatever your network code joins with
client.open_lobby(lobby, done); // the answer has the 8-character code
```

`update_lobby` when players come and go, `close_lobby` when it is over; the client keeps it alive in between. Others find it with `find_lobbies` or, by its code, with `lobby`. Set `unlisted` for a lobby that is only found by its code.

**Never put an IP address in `join_token` or the session.** Strangers can read both. Use the ID of a room on your relay.

### Friends, invitations and parties

| Event | What to do |
|---|---|
| `XL_EVENT_FRIEND_REQUEST` | Ask the player, then `accept_friend` or `decline_friend`. |
| `XL_EVENT_INVITE` | Ask the player. For a game, join `invite.session` as if the title had received `XN_LIVE_INVITE_ACCEPTED`; for a party, `join_party`. Then `dismiss_invite`. |
| `XL_EVENT_PARTY` | The party changed. If its session did, and the game and `network_version` are yours, follow the leader there. |
| `XL_EVENT_MESSAGE` | Show it. |
| `XL_EVENT_SIGN_IN_FAILED` | If `event.final`, tell the player: it is not tried again. Otherwise it is. |

A party leader calls `set_party_session` when a session starts, and with `std::nullopt` when it ends. After a match, `report_met` fills the list of recent players.

### The same account on another device

On the device that has the account, `link_code` gives an 8-character code that is good for five minutes. On the new one, instead of `start`:

```cpp
client.claim_device(code, "Switch OLED", [](const xenon_live::Result<xenon_live::Nothing>& linked) {
    // signed in with the account of the other device
});
```

This has to happen before the new device has an account of its own, so ask "New player, or do you have an account?" before the first `start`.

### Cloud saves

The server stores what it is given and cannot read it: **encrypt first**. `keys.hpp` of the PC and Switch examples has AES-256-GCM for that.

```cpp
const example::SaveKey secret = example::save_key(folder / "saves.key");
example::SaveNonce nonce;
const auto data = example::encrypt(secret, nonce, bytes);
client.put_save(TITLE, "slot1", data, nonce, known_version, done);
```

`known_version` is the version this device last saw: 0 for a new slot, and -1 to overwrite whatever is there. If another device has stored a newer one, the answer is `409`: ask the player which one to keep. The key is not linked along with the account: for saves on two devices, the player has to take `saves.key` to the other one, for example as a QR code.

## 4. XenonRecomp: let the game's own calls do it

A title that writes achievements and statistics through XAM already says all of it. [`sdk/xenonrecomp/xenon_live_xam.hpp`](../sdk/xenonrecomp/xenon_live_xam.hpp) translates those calls:

| The title calls | The bridge |
|---|---|
| `XamUserGetXUID`, `XamUserGetName` | gives the account's |
| `XUserWriteAchievements` | unlocks |
| `XUserCreateAchievementEnumerator`, `XamEnumerate` | lists the achievements |
| `XSessionWriteStats`, `XUserReadStats` | writes and reads leaderboards |
| `XSessionSearchEx` | searches the open lobbies |
| `XInviteSend` | invites to the current session |
| `XamShowFriendsUI`, `…GamerCardUI`, `…AchievementsUI`, `…PartyUI`, `…PlayersUI` | calls your user interface |

1. Link the bridge: `target_link_libraries(my_game PRIVATE xenon_live::xam)`.
2. Make it after the client and the guest memory, before the game starts. Destroy it before the client.

   ```cpp
   xenon_live::XamConfig config;
   config.base = base; // where guest address 0 is
   config.title_id = TITLE;
   config.network_version = NETWORK_VERSION;
   config.set_event = [](std::uint32_t handle, bool signaled) { /* your kernel's event */ };
   config.current_thread = [] { return std::uint32_t{}; /* your kernel's thread */ };
   config.queue_apc = [](std::uint32_t thread, std::uint32_t routine, std::uint32_t error, std::uint32_t length,
                         std::uint32_t overlapped) { /* your kernel's APC */ };
   config.board_of = [](std::uint32_t view) { return view == 1 ? std::string("lap.harbor") : "view." + std::to_string(view); };
   config.show_friends = [] { /* open your friends screen */ };
   bridge = std::make_unique<xenon_live::XamBridge>(client, config); // the hooks look for a global of this name
   ```

3. Copy [`xenon_live_xam_hooks.inl.example`](../sdk/xenonrecomp/xenon_live_xam_hooks.inl.example) into one source file, after `ppc_recomp_shared.h`. Delete the hooks that the title does not import or your port already has.
4. **Compare each hook with a call of it in the recompiled code.** Titles link some of these functions statically and under other names, and then you have to find them first.
5. In your `NtClose`: `if (bridge->CloseHandle(handle)) return 0;`

What to know:

- The bridge follows the public documentation of the structures and is tested against a simulated guest memory, not against every title. Start with achievements, which nearly all titles do alike.
- With an `XOVERLAPPED`, a call completes later. Without one it waits for the server, for at most ten seconds; set `config.pump` if your transport has to be pumped on that thread.
- A user interface callback that is empty makes the call fail, as if the guide could not be opened.
- Everything else, such as presence, parties and accepting invitations, is up to the port: [chapter 3](#3-use-it-in-the-game).

## 5. Describe your game to the server

Without any setup, the server takes achievements and leaderboards of any title, up to 200 G each and 2000 G together. With a [manifest](../examples/titles/README.md), it knows their names and what they are worth. Ship one with your port, so that whoever hosts a server can put it in their `XENON_LIVE_TITLES_DIR`.

## 6. Before you release

- Let the player choose the server, or turn it off. Do not sign anyone in without asking.
- Show the player their friend code: without it, nobody can find them.
- Tell players that uninstalling the game can delete the account, and offer to link a second device.
- Use `https://`. Plain HTTP is for a server on your own PC.
- Try it in airplane mode: the game has to start, and an achievement unlocked there has to arrive later.
- Try it from two devices at once, and with a friend who blocks the other.
- Do not put pictures or texts of the original game on the server.
