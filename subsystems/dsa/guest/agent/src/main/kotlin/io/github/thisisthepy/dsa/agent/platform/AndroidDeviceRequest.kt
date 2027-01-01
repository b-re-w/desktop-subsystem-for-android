package io.github.thisisthepy.dsa.agent.platform

import android.Manifest
import android.app.ActivityManager
import android.app.IUidObserver
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.os.IBinder
import android.os.ServiceManager
import io.github.thisisthepy.dsa.agent.tasks.DeviceRequest

/**
 * A question of Android's about a device, as UsbService and SerialManagerService put it to SystemUI's
 * dialogs: read from the intent, and answered the way those dialogs answer.
 */
abstract class AndroidDeviceRequest private constructor(
    protected val context: Context,
    final override val packageName: String,
    protected val uid: Int,
) : DeviceRequest {
    final override val appLabel: String = try {
        val packages = context.packageManager
        packages.getApplicationLabel(packages.getApplicationInfo(packageName, 0)).toString()
    } catch (e: PackageManager.NameNotFoundException) {
        packageName
    }

    @Suppress("DEPRECATION")
    final override val taskId: Int =
        context.getSystemService(ActivityManager::class.java)
            .getRunningTasks(Int.MAX_VALUE)
            .firstOrNull { it.baseActivity?.packageName == packageName }
            ?.taskId ?: 0

    private val ended = mutableListOf<() -> Unit>()

    /** Hears of the app's end, for which the activity manager says that its uid is gone. */
    override fun follow(gone: () -> Unit) {
        val manager = ActivityManager::class.java.getMethod("getService").invoke(null)
            ?: throw IllegalStateException("the activity manager is not there")
        val observer = object : IUidObserver.Stub() {
            override fun onUidGone(uid: Int, disabled: Boolean) {
                if (uid == this@AndroidDeviceRequest.uid) gone()
            }

            override fun onUidActive(uid: Int) = Unit

            override fun onUidIdle(uid: Int, disabled: Boolean) = Unit

            override fun onUidStateChanged(uid: Int, procState: Int, procStateSeq: Long, capability: Int) = Unit

            override fun onUidProcAdjChanged(uid: Int, adj: Int) = Unit

            override fun onUidCachedChanged(uid: Int, cached: Boolean) = Unit
        }
        val whole = Int::class.javaPrimitiveType
        manager.javaClass
            .getMethod("registerUidObserver", IUidObserver::class.java, whole, whole, String::class.java)
            .invoke(manager, observer, UID_OBSERVER_GONE, PROCESS_STATE_UNKNOWN, context.packageName)
        atEnd {
            manager.javaClass.getMethod("unregisterUidObserver", IUidObserver::class.java).invoke(manager, observer)
        }
        // One that ended before is not told of any more.
        val importance = ActivityManager::class.java.getMethod("getUidImportance", whole)
            .invoke(context.getSystemService(ActivityManager::class.java), uid)
        if (importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_GONE) gone()
    }

    /** Has [work] done once the question is over. */
    protected fun atEnd(work: () -> Unit) {
        ended += work
    }

    final override fun answer(allowed: Boolean, keep: Boolean) {
        for (work in ended) {
            try {
                work()
            } catch (e: Exception) {
                AndroidLog.warn("what followed a question about a device was not let go of", e)
            }
        }
        ended.clear()
        tell(allowed, keep)
    }

    protected abstract fun tell(allowed: Boolean, keep: Boolean)

    /** UsbManager.requestPermission: a yes is written to UsbService, and either goes to the app's intent. */
    private class Usb(
        context: Context,
        packageName: String,
        uid: Int,
        private val device: UsbDevice,
        private val result: PendingIntent,
    ) : AndroidDeviceRequest(context, packageName, uid) {
        private val service: Any = (Class.forName("android.hardware.usb.IUsbManager\$Stub"))
            .getMethod("asInterface", IBinder::class.java)
            .invoke(null, ServiceManager.getService(Context.USB_SERVICE))
            ?: throw IllegalStateException("UsbService is not there")

        /** Android 17's keeps an answer if it is told to; Android 16's has no such word. */
        private val keeps = service.javaClass.methods.firstOrNull { it.name == GRANT && it.parameterCount == 4 }

        override val deviceName: String = device.productName?.takeIf { it.isNotBlank() } ?: device.deviceName
        override val canKeep: Boolean get() = keeps != null
        override val recordsSound: Boolean =
            hasSound(device) && context.packageManager.checkPermission(Manifest.permission.RECORD_AUDIO, packageName) !=
                PackageManager.PERMISSION_GRANTED

        override fun follow(gone: () -> Unit) {
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    val left = intent.getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice::class.java)
                    if (left?.deviceName == device.deviceName) gone()
                }
            }
            val detached = IntentFilter(UsbManager.ACTION_USB_DEVICE_DETACHED)
            context.registerReceiver(receiver, detached, Context.RECEIVER_NOT_EXPORTED)
            atEnd { context.unregisterReceiver(receiver) }
            super.follow(gone)
        }

        override fun tell(allowed: Boolean, keep: Boolean) {
            var granted = false
            try {
                if (allowed) {
                    val keeps = keeps
                    if (keeps != null) {
                        keeps.invoke(service, device, packageName, uid, keep)
                    } else {
                        service.javaClass
                            .getMethod(GRANT, UsbDevice::class.java, Int::class.javaPrimitiveType)
                            .invoke(service, device, uid)
                    }
                    granted = true
                }
            } finally {
                val answer = Intent()
                    .putExtra(UsbManager.EXTRA_DEVICE, device)
                    .putExtra(UsbManager.EXTRA_PERMISSION_GRANTED, granted)
                try {
                    result.send(context, 0, answer)
                } catch (e: PendingIntent.CanceledException) {
                    AndroidLog.info("$packageName no longer waits for the answer about its device")
                }
            }
        }

        private companion object {
            const val GRANT = "grantDevicePermission"

            /** UsbDevice.getHasAudioCapture, which the SDK hides: an interface of sound that has a way in. */
            fun hasSound(device: UsbDevice): Boolean = (0 until device.interfaceCount).any { at ->
                val one = device.getInterface(at)
                one.interfaceClass == UsbConstants.USB_CLASS_AUDIO &&
                    (0 until one.endpointCount).any { one.getEndpoint(it).direction == UsbConstants.USB_DIR_IN }
            }
        }
    }

    /** SerialManager.openPort of Android 17: SerialManagerService waits for the answer by its token. */
    private class Serial(
        context: Context,
        packageName: String,
        uid: Int,
        private val port: String,
        private val token: IBinder,
    ) : AndroidDeviceRequest(context, packageName, uid) {
        override val deviceName: String get() = port
        override val canKeep: Boolean get() = true
        override val recordsSound: Boolean get() = false

        override fun tell(allowed: Boolean, keep: Boolean) {
            val ports = context.getSystemService("serial")
                ?: throw IllegalStateException("SerialManager is not there")
            ports.javaClass
                .getMethod(
                    if (allowed) "grantSerialPortAccess" else "revokeSerialPortAccess",
                    String::class.java,
                    Int::class.javaPrimitiveType,
                    Boolean::class.javaPrimitiveType,
                    IBinder::class.java,
                )
                .invoke(ports, port, uid, keep, token)
        }
    }

    companion object {
        private const val UID_OBSERVER_GONE = 1 shl 1
        private const val PROCESS_STATE_UNKNOWN = -1

        /** UsbManager's and SerialManager's extras on the dialogs' intents, which the SDK does not publish. */
        private const val USB_PACKAGE = "android.hardware.usb.extra.PACKAGE"
        private const val SERIAL = "android.hardware.serial.EXTRA_"

        /** The question [intent] has, or null when it lacks a part of it. */
        fun of(context: Context, intent: Intent): AndroidDeviceRequest? {
            val port = intent.getStringExtra(SERIAL + "PORT")
            return if (port != null) {
                val token = intent.extras?.getBinder(SERIAL + "REQUEST_TOKEN") ?: return null
                val packageName = intent.getStringExtra(SERIAL + "PACKAGE_NAME") ?: return null
                val uid = intent.getIntExtra(SERIAL + "UID", -1).takeIf { it >= 0 } ?: return null
                Serial(context, packageName, uid, port, token)
            } else {
                val device = intent.getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice::class.java) ?: return null
                val result = intent.getParcelableExtra(Intent.EXTRA_INTENT, PendingIntent::class.java) ?: return null
                val packageName = intent.getStringExtra(USB_PACKAGE) ?: return null
                val uid = intent.getIntExtra(Intent.EXTRA_UID, -1).takeIf { it >= 0 } ?: return null
                Usb(context, packageName, uid, device, result)
            }
        }
    }
}
