# Build an unsigned iOS IPA

The IPA contains one NVN game for arm64 iPhones and iPads running iOS or iPadOS 26 or later. A hardware keyboard or game controller supplies gameplay input. Guest software-keyboard prompts return a cancellation. Game audio honors Silent Mode and mixes with other audio.

On a Mac, select Xcode with the iPhoneOS 26 SDK or later and the Metal toolchain. Install the Rust device target.

```sh
rustup target add aarch64-apple-ios
```

From the repository root, give the wrapper a new IPA path followed by the usual `nxb build` inputs and options. The wrapper runs `nxb` from `PATH`, sets the temporary app output (`-o`), and removes the app after packaging. Add `--auto-analyze` for a game without a title module.

```sh
sh tools/ios/build-game-ipa.sh "$PWD/Game.ipa" "<game folder>" -k "<prod.keys>"
```

To keep a Mac app for reuse, retain the Metal shader source when building it. An existing app prepared this way can go straight to the second command.

```sh
NXB_KEEP_MSL=1 nxb build "<game folder>" -k "<prod.keys>" --platform mac -o "$PWD/Game.app"
sh tools/ios/build-ipa.sh "$PWD/Game.app" "$PWD/Game.ipa"
```

Choose a new IPA path outside the input app. The script links the rewritten modules into a device framework, compiles the device Metal libraries, and builds the UIKit host. It checks the staged files against the SHA-256 receipt for that build, verifies the ZIP, and prints the unsigned IPA's SHA-256.

To check staging and input validation with synthetic files, run `sh tools/ios/test-package.sh`. The same fixture runs in `tools/check.sh test`.
