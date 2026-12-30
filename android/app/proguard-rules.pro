# UniFFI/JNA keep rules live in :core-android's consumer-rules.pro.
# Release builds must still be smoke-checked on a device (see plan risks).

# Glance keys placed widgets by GlanceAppWidget class name in DataStore; keep
# subclasses distinct and un-obfuscated so R8 cannot merge or rename them.
-keep class * extends androidx.glance.appwidget.GlanceAppWidget
