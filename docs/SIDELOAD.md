# Installing the iPad app from Linux (free Apple ID, no Mac)

CI builds an **unsigned** `tether.ipa`. A sideloading tool on the laptop signs it with your Apple ID and installs it over the cable.
Free accounts get 7-day signatures, so you repeat the install once a week (about one minute). Your settings survive a reinstall.

**Tool:** [iloader](https://github.com/nab138/iloader). It is SideStore's official Linux installer, ships a Fedora RPM, and can install any IPA.
(v2.4.3 at the time of writing. AltServer-Linux is unmaintained, so it is not used.)

## What you need
- A free Apple ID. **Use a spare one if you can.** iloader logs in to Apple's developer services with it, and the signing certificate is stored on the laptop.
- A passcode set on the iPad (Apple requires it for sideloaded apps).
- Internet on the laptop **during install only**. Signing talks to Apple. The tether data path never uses the network.

## 1. Get the .ipa
```sh
scripts/fetch-ipa.sh        # newest successful CI build -> dist/tether.ipa
```
CI artifacts expire after 30 days. If none is left, run `gh workflow run ios.yml`, wait ~5 minutes, then fetch again.

## 2. Install iloader (once)
```sh
gh release download -R nab138/iloader -p 'iloader-linux-x86_64.rpm' -D /tmp
sudo dnf install /tmp/iloader-linux-x86_64.rpm
```
(Or download `iloader-linux-x86_64.rpm` from the releases page in a browser.)

## 3. First install
Order matters: the iPad only shows *VPN & Device Management* (and normally *Developer Mode*) **after** a sideloaded app is installed.

1. Plug in the iPad, unlock it, and tap **Trust** if asked. Check with `target/release/tether probe 62078`; it should print `connected OK`.
2. Turn on Developer Mode (iPadOS 16+; free-account apps need it). The switch is hidden until you reveal it from the laptop:
   ```sh
   idevicedevmodectl reveal      # from libimobiledevice-utils, already installed
   ```
   Then on the iPad: **Settings → Privacy & Security → Developer Mode → On**, restart, and confirm **Turn On** after the reboot.
3. Start **iloader** and sign in with the Apple ID. Enter the 2-factor code if Apple asks. On KDE Wayland start it like this,
   otherwise *Import IPA* silently fails to open the file picker:
   ```sh
   GDK_BACKEND=x11 iloader
   ```
4. Choose **Import IPA** and pick `dist/tether.ipa`. Wait until iloader reports that the install finished. The tether icon then appears on the iPad.
5. Only now: **Settings → General → VPN & Device Management →** your Apple ID → **Trust**.
6. Open **tether** on the iPad. It should say *Waiting for laptop…*. On the laptop:
   ```sh
   target/release/tether --extend
   ```

## 4. Every 7 days: re-sign
When the signature expires, the app stops opening. Plug in, start iloader, and **Import IPA** `dist/tether.ipa` again.
That is the same bundle ID, so it doesn't use up a new App ID.

### Optional: refresh on the iPad without the laptop
iloader can also install **SideStore**, which re-signs apps on the iPad itself. It needs the free *LocalDevVPN* app from the App Store and Wi-Fi during the refresh.
That costs a second app slot (SideStore + tether = 2 of 3). Since the iPad is plugged into the laptop daily anyway, the plain weekly iloader re-install is simpler.

## Free Apple ID limits (Apple's rules, not ours)
| Limit | Effect here |
|---|---|
| Signature valid 7 days | Weekly re-install (step 4) |
| 3 sideloaded apps at a time | tether uses 1 |
| 10 new App IDs per 7 days | Only new bundle IDs count; re-installing tether doesn't |
| No paid entitlements | tether needs none: no push, no iCloud, no network extensions |

## Troubleshooting
- **iloader doesn't see the iPad:** `systemctl status usbmuxd` should be active while the iPad is plugged in, and `idevice_id -l` should list it.
  If not, unplug and replug, unlock, and tap Trust. iloader's logs are in `~/.local/share/me.nabdev.iloader/logs/`.
- **Clicking *Import IPA* does nothing:** the GTK file picker fails under Wayland. Quit iloader and start it with `GDK_BACKEND=x11 iloader`.
  Also make sure the iPad is selected in iloader's device list.
- **"Untrusted Developer" when opening tether:** do step 5 of the first install.
- **No Developer Mode switch in Settings:** run `idevicedevmodectl reveal` with the iPad plugged in and unlocked.
- **App opens then says nothing / laptop waits forever:** `target/release/tether probe` should print `connected OK` while the app is in the foreground.
  "refused" means the app isn't open or is in the background.
- **Too many App IDs:** wait for the 7-day window to roll over, or revoke old ones from iloader's certificate/App ID view.
