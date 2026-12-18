package com.wordhunter.app;

import android.app.NativeActivity;
import android.content.Intent;

/**
 * WordHunter entry activity (declared in [package.metadata.android] of
 * native/Cargo.toml): the framework NativeActivity so the android-activity
 * glue and winit keep working, plus result recording for the SAF file
 * picker. The NDK glue drops NativeActivity activity results, so this
 * subclass is the only way to receive the picked document URI:
 * pickerResultUri is null while no result is pending, "" when the
 * picker was cancelled, otherwise the content:// URI string. The Rust
 * side polls it via JNI (android_jni::poll_document_picker).
 *
 * This class is compiled to classes.dex and injected into the APK by
 * scripts/inject-picker-dex.ps1 — without the dex the app cannot
 * start (ClassNotFoundException for this class).
 */
public class MainActivity extends NativeActivity {
    public static final int PICKER_REQUEST = 0xAC71;
    public static volatile String pickerResultUri = null;

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == PICKER_REQUEST) {
            String uri = "";
            if (resultCode == RESULT_OK && data != null && data.getData() != null) {
                uri = data.getData().toString();
            }
            pickerResultUri = uri;
        }
    }
}
