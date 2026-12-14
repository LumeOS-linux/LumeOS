package com.lume.connect.sdk;

import com.lume.connect.sdk.ILumeEventCallback;

interface ILumeBridge {
    int getProtocolVersion();
    boolean isPrivilegedReady();
    String getConnectionStatusJson();

    /** Runs a command inside lume-connect's warm uid=2000 Shizuku UserService. */
    String execShell(String command);

    /** Publishes a JSON payload to the Lume bus (targetDevice = null or "" for broadcast). */
    boolean publishBus(String targetDevice, String topic, String payloadJson);

    /** Requests a headset switch across Desktop/Phone/Tablet via the Lume Connect hub. */
    String switchHeadset(String targetDevice);

    /** Queries bonded Bluetooth devices via uid=2000 BLUETOOTH_PRIVILEGED. */
    String btListJson();

    /** Repairs runtime/privileged permissions for a satellite app via lume-connect's uid=2000 daemon. */
    String repairSatelliteApp(String packageName, in String[] permissions);

    void registerCallback(ILumeEventCallback callback);
    void unregisterCallback(ILumeEventCallback callback);
}
