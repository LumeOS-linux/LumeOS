package com.lume.connect.sdk;

oneway interface ILumeEventCallback {
    void onBusEvent(String fromDevice, String topic, String payloadJson);
    void onConnectionStateChanged(String state, String transport, String onlineDevicesJson);
    void onHardwareChord(String chordId);
}
