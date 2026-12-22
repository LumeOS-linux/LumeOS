package com.lume.connect.shizuku;

oneway interface ILumeClipboardCallback {
    void onLocalTextClip(String text, String hash, boolean secret);
    void onLocalImageClip(String uri, String mime);
    // A copy its app marked as secret, text or image: that there was one, and nothing about it.
    void onLocalSecretClip();
}
