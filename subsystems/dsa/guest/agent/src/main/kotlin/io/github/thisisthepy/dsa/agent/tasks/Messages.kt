package io.github.thisisthepy.dsa.agent.tasks

import com.google.protobuf.ByteString
import io.github.thisisthepy.dsa.agent.windowing.Size
import io.github.thisisthepy.dsa.control.v1.AppInfo
import io.github.thisisthepy.dsa.control.v1.AppShortcut
import io.github.thisisthepy.dsa.control.v1.AppShortcuts
import io.github.thisisthepy.dsa.control.v1.PinShortcutRequest
import io.github.thisisthepy.dsx.control.v1.Envelope
import io.github.thisisthepy.dsa.control.v1.InstalledApp
import io.github.thisisthepy.dsa.control.v1.InstalledApps
import io.github.thisisthepy.dsx.control.v1.Rect
import io.github.thisisthepy.dsx.control.v1.GuestWindowRemoved
import io.github.thisisthepy.dsx.control.v1.GuestWindowUpdated
import io.github.thisisthepy.dsa.control.v1.UnlistedAppIcon
import io.github.thisisthepy.dsx.control.v1.SystemMessage

/** The control frames the agent sends, each one encoded Envelope. */
object Messages {
    /** [task], with [display] as the largest size the guest can give it, when known. */
    fun guestWindowUpdated(task: TaskSnapshot, display: Size? = null): ByteArray {
        val bounds = Rect.newBuilder()
            .setLeft(task.bounds.left)
            .setTop(task.bounds.top)
            .setRight(task.bounds.right)
            .setBottom(task.bounds.bottom)
        val update = GuestWindowUpdated.newBuilder()
            .setTaskId(task.taskId)
            .setBounds(bounds)
            .setPackageName(task.packageName.orEmpty())
            .setLabel(task.label)
            .setFocused(task.focused)
            .setDensityDpi(maxOf(0, task.densityDpi))
        if (display != null && display.width > 0 && display.height > 0) {
            update.setMaxWidth(display.width).setMaxHeight(display.height)
        }
        update.setMinWidth(maxOf(0, task.minWidth)).setMinHeight(maxOf(0, task.minHeight))
        update.setTopBarAppearance(
            when (task.statusBar) {
                StatusBarAppearance.LIGHT -> io.github.thisisthepy.dsx.control.v1.TopBarAppearance.TOP_BAR_APPEARANCE_LIGHT
                StatusBarAppearance.DARK -> io.github.thisisthepy.dsx.control.v1.TopBarAppearance.TOP_BAR_APPEARANCE_DARK
                StatusBarAppearance.UNKNOWN -> io.github.thisisthepy.dsx.control.v1.TopBarAppearance.TOP_BAR_APPEARANCE_UNSPECIFIED
            },
        )
        update.setStatusBarColor(task.statusBarColor)
        update.setPrimaryColor(task.primaryColor)
        update.setOrientation(
            when (task.orientation) {
                TaskOrientation.PORTRAIT -> io.github.thisisthepy.dsx.control.v1.GuestWindowOrientation.GUEST_WINDOW_ORIENTATION_PORTRAIT
                TaskOrientation.LANDSCAPE -> io.github.thisisthepy.dsx.control.v1.GuestWindowOrientation.GUEST_WINDOW_ORIENTATION_LANDSCAPE
                TaskOrientation.UNSPECIFIED -> io.github.thisisthepy.dsx.control.v1.GuestWindowOrientation.GUEST_WINDOW_ORIENTATION_UNSPECIFIED
            },
        )
        update.setFullscreen(task.fullscreen)
        update.setFullscreenRequest(
            when (task.fullscreenRequest) {
                FullScreenRequest.EXPLICIT -> io.github.thisisthepy.dsx.control.v1.FullScreenRequest.FULL_SCREEN_REQUEST_EXPLICIT
                FullScreenRequest.BARS_HIDDEN -> io.github.thisisthepy.dsx.control.v1.FullScreenRequest.FULL_SCREEN_REQUEST_BARS_HIDDEN
                FullScreenRequest.NONE -> io.github.thisisthepy.dsx.control.v1.FullScreenRequest.FULL_SCREEN_REQUEST_NONE
            },
        )
        update.setPictureInPicture(task.pictureInPicture)
        update.setTransparentCaption(task.transparentCaption)
        update.setTitleBarContractForced(task.transparentCaption && task.titleBarContractForced)
        if (task.transparentCaption) {
            for (area in task.captionInteractive) {
                update.addCaptionInteractive(
                    Rect.newBuilder().setLeft(area.left).setTop(area.top).setRight(area.right).setBottom(area.bottom),
                )
            }
        }
        update.setCanGoBack(task.canGoBack)
        update.setHandlesDensityChange(task.handlesDensityChange)
        update.setNonResizeable(task.nonResizeable)
        update.setForcedDensityAvailable(task.forcedDensityAvailable)
        update.setBelowTitleBar(task.belowTitleBar)
        update.setUid(maxOf(0, task.uid))
        return Envelope.newBuilder().setGuestWindowUpdated(update).build().toByteArray()
    }

    fun appInfo(packageName: String, details: AppDetails): ByteArray {
        val info = AppInfo.newBuilder()
            .setPackageName(packageName)
            .setLabel(details.label)
            .setIconPng(ByteString.copyFrom(details.iconPng))
            .setCaptionIconPng(ByteString.copyFrom(details.captionIconPng))
            .setMultipleWindows(details.multipleWindows)
        return Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setAppInfo(info)).build().toByteArray()
    }

    fun installedApp(app: LauncherApp): ByteArray {
        val info = InstalledApp.newBuilder()
            .setPackageName(app.packageName)
            .setLabel(app.label)
            .setIconPng(ByteString.copyFrom(app.iconPng))
            .setVersionName(app.versionName)
            .setVersionCode(app.versionCode)
            .setFirstInstallTimeMs(maxOf(0L, app.firstInstallTimeMs))
            .setLastUpdateTimeMs(maxOf(0L, app.lastUpdateTimeMs))
            .setSystemApp(app.systemApp)
            .setAppBytes(maxOf(0L, app.appBytes))
            .setDataBytes(maxOf(0L, app.dataBytes))
            .setCacheBytes(maxOf(0L, app.cacheBytes))
            .setPrimaryAbi(app.primaryAbi)
            .addAllNativeLibraries(io.github.thisisthepy.dsa.agent.install.NativeLibraries.messages(app.nativeLibraries))
            .setSharedUserId(app.sharedUserId)
            .setGame(app.game)
            .setUid(maxOf(0, app.uid))
        return Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setInstalledApp(info)).build().toByteArray()
    }

    fun installedApps(packageNames: List<String>, unlisted: List<UnlistedApp>, complete: Boolean): ByteArray {
        val list = InstalledApps.newBuilder().addAllPackageNames(packageNames).setComplete(complete)
        for (app in unlisted) {
            list.addUnlistedApps(
                io.github.thisisthepy.dsa.control.v1.UnlistedApp.newBuilder()
                    .setPackageName(app.packageName)
                    .setLabel(app.label)
                    .setUid(maxOf(0, app.uid)),
            )
        }
        return Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setInstalledApps(list)).build().toByteArray()
    }

    /** The icon of an app that no launcher lists; [iconPng] is empty when it has none. */
    fun unlistedAppIcon(packageName: String, iconPng: ByteArray, lastUpdateTimeMs: Long): ByteArray =
        Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setUnlistedAppIcon(
            UnlistedAppIcon.newBuilder()
                .setPackageName(packageName)
                .setIconPng(ByteString.copyFrom(iconPng))
                .setLastUpdateTimeMs(maxOf(0L, lastUpdateTimeMs)),
        )).build().toByteArray()

    /** [shortcut] as the host reads it. */
    fun shortcut(shortcut: LauncherShortcut): AppShortcut =
        AppShortcut.newBuilder()
            .setId(shortcut.id)
            .setShortLabel(shortcut.shortLabel)
            .setLongLabel(shortcut.longLabel)
            .setIconPng(ByteString.copyFrom(shortcut.iconPng))
            .setRank(maxOf(0, shortcut.rank))
            .setManifest(shortcut.manifest)
            .setDynamic(shortcut.dynamic)
            .setPinned(shortcut.pinned)
            .build()

    fun appShortcuts(packageName: String, shortcuts: List<LauncherShortcut>): ByteArray =
        Envelope.newBuilder()
            .setSystem(SystemMessage.newBuilder().setAppShortcuts(
                AppShortcuts.newBuilder()
                    .setPackageName(packageName)
                    .addAllShortcuts(shortcuts.map { shortcut(it) }),
            ))
            .build()
            .toByteArray()

    fun pinShortcutRequest(requestId: Int, packageName: String, appLabel: String, pinned: LauncherShortcut): ByteArray =
        Envelope.newBuilder()
            .setSystem(SystemMessage.newBuilder().setPinShortcutRequest(
                PinShortcutRequest.newBuilder()
                    .setRequestId(requestId)
                    .setPackageName(packageName)
                    .setAppLabel(appLabel)
                    .setShortcut(shortcut(pinned)),
            ))
            .build()
            .toByteArray()

    fun guestWindowRemoved(taskId: Int): ByteArray =
        Envelope.newBuilder().setGuestWindowRemoved(GuestWindowRemoved.newBuilder().setTaskId(taskId)).build().toByteArray()
}
