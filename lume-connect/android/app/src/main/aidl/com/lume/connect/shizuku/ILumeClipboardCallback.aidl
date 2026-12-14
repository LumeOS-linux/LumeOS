package com.lume.connect.shizuku;

oneway interface ILumeClipboardCallback {
    void onLocalTextClip(String text, String hash, boolean secret);
    void onLocalImageClip(String uri, String mime);
}
