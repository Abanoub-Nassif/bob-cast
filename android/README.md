# android

Test harness for the Bob Cast Android receiver, run on a real Android emulator in
GitHub Actions.

- `prebuilt/BobCast-1.0.2.apk` is the build under test (package `com.abanoub.bobcast`).
- `capture.py` installs it, opens `HomeActivity`, walks to «استقبال كشاشة» and
  «تسجيل الشاشة», screenshots each screen, and writes the full logcat.
- The `android-emulator` workflow (API 29, x86_64, 720x1600) uploads everything in
  `android/out/` as an artifact.

Nothing here builds the app; it only runs a prebuilt APK and records what it shows.
