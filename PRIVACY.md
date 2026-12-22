# Privacy

Tonegem has no server, no analytics and no ads. Its author receives nothing from you.

**What it reads from Spotify**, after you log in: your user id, playlists, Liked Songs, top songs, recently played songs, search results, and what is playing. It uses them only to show and play your music.

**What it stores, only on your PC:**

| Where | What | How long |
|---|---|---|
| `%APPDATA%\tonegem\token.json` | Your Spotify login token | Until you log out |
| `%APPDATA%\tonegem\config.json` | Settings: Client ID, size, color, playlist order, hidden playlists, last open list | Until you delete it. Playlist order, hidden playlists and last list are cleared on log out |
| `%LOCALAPPDATA%\tonegem\cache\` | Copies of your lists and playlist covers | Not used after 24 hours, deleted at the next start or on log out |
| `%APPDATA%\tonegem\soloist.log` | Output of Spotify Soloist, for troubleshooting | Until you delete it |

**Who it talks to:** only Spotify (its Web API, image servers, and Spotify Soloist, which plays the audio). Spotify handles that data under its own [privacy policy](https://www.spotify.com/legal/privacy-policy/). No cookies are set by Tonegem.

**To disconnect and delete:** choose **Log out** in the settings, then remove the app's access at https://www.spotify.com/account/apps/. To remove everything, also delete the two `tonegem` folders above. Spotify Soloist keeps its own data in `%LOCALAPPDATA%\soloist\`.

Questions: open an issue on GitHub. Don't post tokens or keys there.
