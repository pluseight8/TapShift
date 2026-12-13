package io.github.pluseight8.tapshift;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.InstallSourceInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.pm.Signature;
import android.net.Uri;
import android.os.Bundle;
import android.widget.TextView;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

/**
 * Two fixed launcher targets for the Waydroid system service. Neither accepts
 * a package name, intent, path or URL from the caller. No resident service.
 */
public final class Open extends Activity {
    private static final String STORE = "com.android.vending";
    private static final String GAME = "com.supercell.brawlstars";
    private static final String GOOGLE = "F0:FD:6C:5B:41:0F:25:CB:25:C3:B5:33:46:C8:97:2F:AE:30:F8:EE:74:11:DF:91:04:80:AD:6B:2D:60:DB:83";
    private static final String SUPERCELL = "73:1A:29:E8:0B:7C:A8:9C:7E:9B:39:D3:81:82:1E:E8:DC:CD:1B:04:56:78:2F:78:86:50:94:5E:7D:60:D8:D3";

    private String currentSigner(String name)
            throws PackageManager.NameNotFoundException, NoSuchAlgorithmException {
        PackageInfo info = getPackageManager().getPackageInfo(name,
                PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES));
        ApplicationInfo app = info.applicationInfo;
        if (!name.equals(info.packageName) || app == null || !app.enabled
                || (app.flags & ApplicationInfo.FLAG_SUSPENDED) != 0 || info.signingInfo == null) {
            return "";
        }
        Signature[] signers = info.signingInfo.getApkContentsSigners();
        if (signers == null || signers.length != 1) return "";
        byte[] digest = MessageDigest.getInstance("SHA-256").digest(signers[0].toByteArray());
        StringBuilder text = new StringBuilder();
        for (byte b : digest) {
            if (text.length() != 0) text.append(':');
            text.append(Character.forDigit((b & 255) >> 4, 16));
            text.append(Character.forDigit(b & 15, 16));
        }
        return text.toString();
    }

    private String open(boolean game) throws NoSuchAlgorithmException {
        PackageManager pm = getPackageManager();
        try {
            if (!GOOGLE.equalsIgnoreCase(currentSigner(STORE))) {
                return "Не удалось подтвердить подпись Google Play.";
            }
        } catch (PackageManager.NameNotFoundException missing) {
            return "В текущем профиле нет Google Play.";
        }
        Intent next;
        if (game) {
            try {
                if (!SUPERCELL.equalsIgnoreCase(currentSigner(GAME))) {
                    return "Не удалось подтвердить подпись игры.";
                }
                InstallSourceInfo source = pm.getInstallSourceInfo(GAME);
                // The installer of record can change. Also require the package
                // that actually initiated the last installation or update.
                if (!STORE.equals(source.getInstallingPackageName())
                        || !STORE.equals(source.getInitiatingPackageName())) {
                    return "Android не подтвердил установку Brawl Stars из Google Play.";
                }
            } catch (PackageManager.NameNotFoundException missing) {
                return "В текущем профиле Brawl Stars не установлена.";
            }
            next = pm.getLaunchIntentForPackage(GAME);
            if (next == null || next.getComponent() == null
                    || !GAME.equals(next.getComponent().getPackageName())) {
                return "Не найдено окно запуска игры.";
            }
        } else {
            next = new Intent(Intent.ACTION_VIEW,
                    Uri.parse("https://play.google.com/store/apps/details?id=" + GAME))
                    .setPackage(STORE);
            ResolveInfo result = pm.resolveActivity(next,
                    PackageManager.ResolveInfoFlags.of(PackageManager.MATCH_DEFAULT_ONLY));
            if (result == null || result.activityInfo == null
                    || !STORE.equals(result.activityInfo.packageName)) {
                return "Google Play не обрабатывает ссылки на приложения.";
            }
            next.setClassName(STORE, result.activityInfo.name);
        }
        // Never forward the incoming intent, its extras, data or URI grants.
        startActivity(next.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        return null;
    }

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        String error;
        try {
            if (state != null || !Intent.ACTION_MAIN.equals(getIntent().getAction())) {
                finish();
                return;
            }
            // Only the two read-only files verified at container startup.
            // Reject user-installed copies and updated system apps.
            String id = currentSigner(getPackageName()).replace(":", "");
            String path = getApplicationInfo().sourceDir;
            if (id.length() == 64 && getPackageName().equals("io.tapshift.play.c" + id)
                    && "/system/app/TapShiftPlay/TapShiftPlay.apk".equals(path)) {
                error = open(false);
            } else if (id.length() == 64 && getPackageName().equals("io.tapshift.game.c" + id)
                    && "/system/app/TapShiftGame/TapShiftGame.apk".equals(path)) {
                error = open(true);
            } else {
                error = "Неизвестный компонент TapShift.";
            }
        } catch (PackageManager.NameNotFoundException | RuntimeException | NoSuchAlgorithmException failure) {
            error = "Android не подтвердил проверку пакета или запуск.";
        }
        if (error == null) {
            finish();
        } else {
            TextView detail = new TextView(this);
            detail.setPadding(32, 24, 32, 24);
            detail.setText(error);
            setContentView(detail);
        }
    }
}
