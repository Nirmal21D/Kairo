# Android Collector (Galaxy A33 5G, Android 16 / One UI)

> [!CAUTION]
> **Never commit `android/local.properties`, `android/keystore.properties`, `*.jks`, or bearer tokens.** All three are listed in `.gitignore`.

## 1. G15 Build Environment (No Global Java 8 Changes)
Your G15 already has:
- Android SDK at `%LOCALAPPDATA%\Android\Sdk` (`platforms\android-35`, `android-36`, `build-tools\36.0.0`, `cmdline-tools\latest`)
- `adb.exe` at `%LOCALAPPDATA%\Android\Sdk\platform-tools\adb.exe`

Android Gradle Plugin 8.7 requires **JDK 17** (or 21), while keeping your global Oracle Java 8 untouched:
1. Extract a portable **Eclipse Temurin JDK 17** zip into e.g. `%LOCALAPPDATA%\Programs\temurin-17` (or point to Android Studio's `jbr` directory).
2. In your build PowerShell session only, scope `JAVA_HOME`:
   ```powershell
   $env:JAVA_HOME = "$env:LOCALAPPDATA\Programs\temurin-17"
   $env:PATH = "$env:JAVA_HOME\bin;$env:PATH"
   ```
3. Create gitignored `android/local.properties` (never committed):
   ```properties
   sdk.dir=C:\\Users\\nirma\\AppData\\Local\\Android\\Sdk
   telemetry.cleartextHost=100.75.204.81
   ```
   `app/build.gradle.kts` reads `telemetry.cleartextHost` at build time and generates `network_security_config.xml` permitting HTTP cleartext **exclusively** for that Tailscale IP while blocking cleartext everywhere else (`<base-config cleartextTrafficPermitted="false" />`).

## 2. Release Signing Keystore (Review Commands Before Running)
Keep the release keystore outside the repo so app updates preserve the local Room database:
```powershell
$dataDir = "$env:LOCALAPPDATA\PersonalTelemetryHub"
$ksPath  = "$dataDir\android-release.jks"
& "$env:JAVA_HOME\bin\keytool.exe" -genkeypair `
    -v -keystore $ksPath `
    -alias telemetry-collector `
    -keyalg RSA -keysize 4096 -validity 10000 `
    -dname "CN=PersonalTelemetryCollector, O=Personal, C=IN"

icacls $ksPath /inheritance:r /grant:r "$($env:USERNAME):(R,W)"
```
Then create gitignored `android\keystore.properties` (password entered securely, restricted via `icacls`):
```powershell
$ksSec = Read-Host "Enter keystore password" -AsSecureString
$ksPw  = [Runtime.InteropServices.Marshal]::PtrToStringAuto([Runtime.InteropServices.Marshal]::SecureStringToBSTR($ksSec))
@"
storeFile=$($ksPath -replace '\\','\\\\')
storePassword=$ksPw
keyAlias=telemetry-collector
keyPassword=$ksPw
"@ | Set-Content -Path "C:\Nirmal\Personal Pro\android\keystore.properties" -Encoding UTF8
Remove-Variable ksSec, ksPw
icacls "C:\Nirmal\Personal Pro\android\keystore.properties" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"
```
Back up `android-release.jks` and its password in your password manager / `restic`.

## 3. Register Phone Device on Hub
```powershell
& "$env:LOCALAPPDATA\PersonalTelemetryHub\bin\telemetry-server.exe" `
    --db-path "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry.db" `
    device add a33-phone --kind phone
```

## 4. Installing on Samsung Galaxy A33 5G (One UI / Android 16)
1. **Enable Developer Options & USB Debugging:**
   - *Settings → About phone → Software information → tap Build number 7 times*.
   - *Settings → Developer options → enable USB debugging* (or *Wireless debugging*).
2. **Samsung Auto Blocker check:**
   - One UI's *Auto Blocker* blocks sideloading / USB ADB app installs by default.
   - Temporarily toggle off *Settings → Security and privacy → Auto Blocker* (or *App protection / unknown sources* if copying the APK directly via Samsung Files).
3. **Install & test M1:**
   ```powershell
   adb devices
   adb install -r "C:\Nirmal\Personal Pro\android\app\build\outputs\apk\release\app-release.apk"
   ```
   Open **Personal Telemetry** → **Settings** → enter `http://<tailscale-ip>:8080` and your `a33-phone` token → tap **Save & Test Connection** → switch to **Setup & Health** → tap **Send Test Event** → verify it appears in `/v1/events?source=phone`.
4. **Lock the phone back down afterwards:**
   - Turn **USB debugging** (and **Developer options** if unused) **OFF** when done, and re-enable **Auto Blocker** in *Settings → Security and privacy*.
