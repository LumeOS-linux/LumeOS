package com.lume.connect.shizuku;

oneway interface ILumeClipboardCallback {
    void onLocalTextClip(String text, String hash, boolean secret);
    void onLocalImageClip(String uri, String mime);
    // An image its app marked as secret: that there was one, and nothing about it.
    void onLocalSecretImageClip();
}
