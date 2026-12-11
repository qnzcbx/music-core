package com.musiccore.android

import android.app.Activity
import android.content.ContentUris
import android.content.ContentValues
import android.content.Intent
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.provider.OpenableColumns
import androidx.activity.result.ActivityResult
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin
import java.io.FileNotFoundException
import java.util.concurrent.atomic.AtomicBoolean

@InvokeArg
class MusicStorageArgs {
  var uri: String? = null
  var id: String = ""
  var format: String = ""
  var name: String = ""
  var birth: String? = null
  var size: Long = 0L
  var pending: Boolean = false
  var saf: Boolean = false
}

@TauriPlugin
class MusicStorage(private val activity: Activity) : Plugin(activity) {
  private val context = activity.applicationContext
  private val resolver = context.contentResolver
  private val picking = AtomicBoolean(false)
  private val directory = "Music/拾音/"
  private val audio get() = MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)

  private data class Media(val uri: String, val name: String, val size: Long, val pending: Boolean, val birth: String)

  private fun withArgs(invoke: Invoke, action: (MusicStorageArgs) -> Any) {
    try {
      invoke.resolveObject(action(invoke.parseArgs(MusicStorageArgs::class.java)))
    } catch (error: FileNotFoundException) {
      invoke.reject("saved_file_missing", error)
    } catch (error: SecurityException) {
      invoke.reject("saved_file_missing", error)
    } catch (error: Exception) {
      invoke.reject("file_io_error", error)
    }
  }

  private fun content(value: String?): Uri = Uri.parse(requireNotNull(value)).also {
    require(it.scheme == "content" && !it.authority.isNullOrEmpty())
  }

  private fun mediaUri(value: String?): Uri = content(value).also {
    check(Build.VERSION.SDK_INT >= 29)
    require(it.authority == "media" && it.pathSegments.take(3) == listOf("external_primary", "audio", "media"))
    require(it.pathSegments.size == 4 && ContentUris.parseId(it) >= 0)
  }

  private fun marker(input: MusicStorageArgs): String {
    require(input.id.matches(Regex("[a-f0-9]{32}")))
    require(input.format in listOf("mp3", "flac", "m4a"))
    return "ShiYin-pending-${input.id}.${input.format}"
  }

  @Suppress("DEPRECATION")
  private fun includingPending(uri: Uri): Uri = MediaStore.setIncludePending(uri)

  private fun owned(uri: Uri, exactName: String? = null): Media? {
    val incarnation = if (Build.VERSION.SDK_INT >= 30) "generation_added" else "date_added"
    val storeVersion = if (Build.VERSION.SDK_INT >= 30) {
      MediaStore.getVersion(context, MediaStore.VOLUME_EXTERNAL_PRIMARY)
    } else MediaStore.getVersion(context)
    val columns = arrayOf("_id", "_display_name", "_size", "is_pending", incarnation, "owner_package_name", "relative_path")
    val where = exactName?.let { "_display_name=? AND relative_path=?" }
    val parameters = exactName?.let { arrayOf(it, directory) }
    resolver.query(includingPending(uri), columns, where, parameters, null)?.use { rows ->
      while (rows.moveToNext()) {
        if (rows.getString(5) != context.packageName || rows.getString(6) != directory) continue
        val name = rows.getString(1)
        val pending = rows.getInt(3) != 0
        if (exactName != null && (!pending || name != exactName)) continue
        val item = ContentUris.withAppendedId(audio, rows.getLong(0))
        return Media(item.toString(), name, rows.getLong(2), pending, "$storeVersion:${rows.getLong(4)}")
      }
    } ?: Unit
    return null
  }

  @Command
  fun sdk(invoke: Invoke) = invoke.resolveObject(mapOf("sdk" to Build.VERSION.SDK_INT))

  @Command
  fun begin(invoke: Invoke) = withArgs(invoke) { input ->
    check(Build.VERSION.SDK_INT >= 29)
    val markerName = marker(input)
    val mime = when (input.format) {
      "mp3" -> "audio/mpeg"
      "flac" -> "audio/flac"
      else -> "audio/mp4"
    }
    val values = ContentValues().apply {
      put("_display_name", markerName)
      put("mime_type", mime)
      put("relative_path", directory)
      put("is_pending", 1)
    }
    val row = requireNotNull(resolver.insert(audio, values))
    val media = requireNotNull(owned(row))
    check(media.pending && media.name == markerName)
    media
  }

  @Command
  fun lookup(invoke: Invoke) = withArgs(invoke) { input ->
    val media = if (input.uri == null) owned(audio, marker(input)) else owned(mediaUri(input.uri))
    mapOf("media" to media?.takeIf { input.birth == null || it.birth == input.birth })
  }

  @Command
  fun write(invoke: Invoke) = withArgs(invoke) { input ->
    val uri = mediaUri(input.uri)
    val media = requireNotNull(owned(uri))
    check(media.pending && media.birth == input.birth && media.name == marker(input))
    requireNotNull(resolver.openFileDescriptor(uri, "w")).use { fd -> mapOf("fd" to fd.detachFd()) }
  }

  @Command
  fun publish(invoke: Invoke) = withArgs(invoke) { input ->
    val uri = mediaUri(input.uri)
    val media = requireNotNull(owned(uri))
    check(media.pending && media.birth == input.birth && media.name == marker(input))
    require(input.name.isNotBlank() && input.name.length <= 128 && '/' !in input.name && '\\' !in input.name)
    require(input.name.endsWith(".${input.format}") && input.size > 0)
    requireNotNull(resolver.openFileDescriptor(uri, "r")).use { fd -> check(fd.statSize == input.size) }
    val values = ContentValues().apply {
      put("_display_name", input.name)
      put("is_pending", 0)
    }
    check(resolver.update(uri, values, null, null) == 1)
    requireNotNull(owned(uri)).also { check(!it.pending && it.birth == input.birth) }
  }

  @Command
  fun deleteOwned(invoke: Invoke) = withArgs(invoke) { input ->
    val uri = mediaUri(input.uri)
    val media = owned(uri)
    if (media != null) {
      check(media.birth == input.birth && media.pending == input.pending)
      if (input.pending) check(media.name == marker(input))
      check(resolver.delete(uri, null, null) == 1)
    }
    mapOf("deleted" to true)
  }

  @Command
  fun open(invoke: Invoke) = withArgs(invoke) { input ->
    val uri = content(input.uri)
    if (input.saf && resolver.persistedUriPermissions.none { it.uri == uri && it.isReadPermission }) {
      throw SecurityException("document grant is unavailable")
    }
    var name: String? = null
    resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor: Cursor ->
      if (cursor.moveToFirst()) name = cursor.getString(0)
    }
    val file = resolver.openAssetFileDescriptor(uri, "r") ?: throw FileNotFoundException()
    file.use {
      val length = it.length
      if (length <= 0) throw FileNotFoundException("Non-seekable or empty audio")
      mapOf("fd" to it.parcelFileDescriptor.detachFd(), "offset" to it.startOffset, "length" to length, "name" to name)
    }
  }

  @Command
  fun choose(invoke: Invoke) {
    if (!picking.compareAndSet(false, true)) {
      invoke.reject("capability_unsupported")
      return
    }
    try {
      val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
        addCategory(Intent.CATEGORY_OPENABLE)
        type = "audio/*"
        putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
      }
      startActivityForResult(invoke, intent, "selected")
    } catch (error: Exception) {
      picking.set(false)
      invoke.reject("file_io_error", error)
    }
  }

  @ActivityCallback
  private fun selected(invoke: Invoke, result: ActivityResult) {
    picking.set(false)
    val data = result.data
    if (result.resultCode != Activity.RESULT_OK || data == null) {
      invoke.resolveObject(mapOf("items" to emptyList<Any>()))
      return
    }
    val uris = linkedSetOf<Uri>()
    data.data?.let { uris.add(it) }
    data.clipData?.let { clips -> repeat(minOf(clips.itemCount, 128)) { i -> clips.getItemAt(i).uri?.let(uris::add) } }
    val items = uris.mapNotNull { uri ->
      if (uri.scheme != "content") return@mapNotNull null
      val before = resolver.persistedUriPermissions.any { it.uri == uri && it.isReadPermission }
      if (!before) {
        try {
          resolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        } catch (_: SecurityException) {
          return@mapNotNull null
        }
      }
      val equivalent = if (Build.VERSION.SDK_INT >= 29) {
        runCatching { MediaStore.getMediaUri(context, uri)?.toString() }.getOrNull()
      } else null
      mapOf("uri" to uri.toString(), "mediaUri" to equivalent, "newGrant" to !before)
    }
    invoke.resolveObject(mapOf("items" to items, "denied" to uris.size - items.size))
  }

  @Command
  fun release(invoke: Invoke) = withArgs(invoke) { input ->
    val uri = content(input.uri)
    if (resolver.persistedUriPermissions.any { it.uri == uri && it.isReadPermission }) {
      resolver.releasePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    mapOf("released" to true)
  }
}
