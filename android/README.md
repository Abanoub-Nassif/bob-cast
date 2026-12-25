# android

Test harness for the Bob Cast Android receiver, run on a real Android emulator in
GitHub Actions.

- No APK is stored in the repo. `capture.py` installs the release asset
  (`BobCast-<version>.apk` from the latest release), or a local file passed in
  `BOBCAST_APK` / `BOBCAST_APK_URL`. Package: `com.abanoub.bobcast`.
- `capture.py` installs it, opens `HomeActivity`, walks to «استقبال كشاشة» and
  «تسجيل الشاشة», screenshots each screen, and writes the full logcat.
- The `android-emulator` workflow (API 33, x86_64, 720x1600) uploads everything in
  `android/out/` as an artifact.

Nothing here builds the app; it only runs a prebuilt APK and records what it shows.
