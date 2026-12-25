# lume-mirror-server.dex

The phone's side of Phone Mirroring, built from
`lume-connect/mirror-server/src/com/lume/mirror/MirrorServer.java`. It goes into
`lume-mirror` as it is, and only runs on a phone if it is byte for byte this one.

Its sha256:

    433e9b8af2830831bfae6cc17c2146ec3e0f134fff2ff961d755dda9a583467f

To make it from its source and compare the two:

```sh
ANDROID_SDK_ROOT=<sdk> JAVA_HOME=<jdk 17> bash lume-connect/mirror-server/build.sh --check
```

The script fixes the versions of the JDK, of `android.jar` and of d8. Without
`--check` it writes the file and its sum here. Whoever changes the source does it
in the same commit; a test holds the sum against the file.
