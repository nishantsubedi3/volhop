# Keep JNI entry points when R8/ProGuard is enabled.
-keepclasseswithmembernames class * {
    native <methods>;
}
-keep class com.volhop.app.model.** { *; }
