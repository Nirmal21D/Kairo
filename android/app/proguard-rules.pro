# Room database & generated _Impl instantiated via reflection in Room.databaseBuilder()
-keep class * extends androidx.room.RoomDatabase { *; }
-keep class com.personaltelemetry.collector.data.QueueDatabase_Impl { *; }
-keep class * extends androidx.room.migration.Migration { *; }
-keep @androidx.room.Entity class * { *; }
-keep @androidx.room.Dao interface * { *; }
-dontwarn androidx.room.paging.**

# WorkManager workers & BootReceiver
-keep class * extends androidx.work.ListenableWorker {
    public <init>(android.content.Context, androidx.work.WorkerParameters);
}
-keep class com.personaltelemetry.collector.sync.BootReceiver { *; }

# Kotlinx Serialization models & generated companion serializers
-keepattributes *Annotation*, InnerClasses, Signature
-dontnote kotlinx.serialization.AnnotationsKt
-keepclassmembers class com.personaltelemetry.collector.network.** { *; }
-keep,includedescriptorclasses class com.personaltelemetry.collector.network.**$$serializer { *; }
-keepclassmembers class com.personaltelemetry.collector.network.**$Companion {
    kotlinx.serialization.KSerializer serializer(...);
}
