import 'package:atrium/utils.dart';
import 'package:dio/dio.dart';
import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:webdav_client/webdav_client.dart';

FileType fileType(File? file) {
  if (file == null || file.name == null) return FileType.other;
  var ext = file.name!.split(".").last.toLowerCase();
  return fileTypeFromExt(ext);
}

// Sort : folders first and then alphabetically regardless of case
int foldersFirstThenAlphabetically(File a, File b) {
  if (a.isDir! && !(b.isDir!)) {
    return -1;
  }
  if (!(a.isDir!) && (b.isDir!)) {
    return 1;
  }
  if (a.name != null && b.name != null) {
    final cmp = a.name!.toLowerCase().compareTo(b.name!.toLowerCase());
    if (cmp != 0) return cmp;
    return a.name!.compareTo(b.name!);
  }
  return 0;
}

String formatTime(DateTime? d) {
  if (d == null) return "-";
  return "${d.year.toString()}-${d.month.toString().padLeft(2, "0")}-${d.day.toString().padLeft(2, "0")} ${d.hour.toString().padLeft(2, "0")}:${d.minute.toString().padLeft(2, "0")}:${d.second.toString().padLeft(2, "0")}";
}

String? joinQueryParameters(Map<String, String> params) {
  return params.entries
      .map((MapEntry<String, String> e) => '${e.key}=${e.value}')
      .join('&');
}

/// Leading widget for a file tile: an icon for its [type], or a
/// thumbnail for images.
Widget fileTypeWidget(
  Client client,
  File file,
  FileType type,
  CancelToken cancelToken,
) {
  if (file.isDir != null && file.isDir!) {
    return const Icon(Icons.folder, size: 30);
  }
  if (file.name != null && file.name!.toLowerCase().endsWith('.zip')) {
    return const Icon(Icons.folder_zip, size: 30);
  }
  switch (type) {
    case FileType.document:
      return const Icon(Icons.article, size: 30);
    case FileType.image:
      return FileThumbnail(
        client: client,
        file: file,
        cancelToken: cancelToken,
      );
    case FileType.media:
      return const Icon(Icons.play_circle, size: 30);
    case FileType.pdf:
      return const Icon(Icons.picture_as_pdf, size: 30);
    case FileType.text:
      return const Icon(Icons.description, size: 30);
    default:
      return const Icon(Icons.file_present_rounded, size: 30);
  }
}

/// Maximum number of thumbnails kept in [_thumbnailCache]. Each entry holds
/// the full image bytes, so this bounds memory while still covering the
/// visible list and recent scroll-backs.
const int _kThumbnailCacheMaxEntries = 100;

/// A bounded, least-recently-used cache of loaded image providers.
///
/// A thumbnail is fetched once per file version and then reused, so rebuilding
/// the explorer list — which happens continuously during a drag & drop — does
/// not re-download and re-decode the images.
class _ThumbnailCache {
  final Map<String, ImageProvider> _entries = <String, ImageProvider>{};

  ImageProvider? get(String key) {
    final ImageProvider? value = _entries.remove(key);
    if (value != null) {
      _entries[key] = value; // mark as most recently used
    }
    return value;
  }

  void put(String key, ImageProvider value) {
    _entries.remove(key);
    _entries[key] = value;
    while (_entries.length > _kThumbnailCacheMaxEntries) {
      _entries.remove(_entries.keys.first);
    }
  }
}

final _ThumbnailCache _thumbnailCache = _ThumbnailCache();

/// Cache identity for [file]: its path plus modification time and size, so a
/// changed file is re-fetched while an unchanged one reuses the cached image.
String _thumbnailCacheKey(File file) =>
    '${file.path}|${file.mTime?.millisecondsSinceEpoch}|${file.size}';

/// The 30x30 leading thumbnail for an image file.
///
/// The image is loaded once and stored in [_thumbnailCache], so rebuilding the
/// list — which happens continuously during a drag & drop — does not re-fetch
/// it. Previously the fetch future was created inline in `build`, so every
/// rebuild restarted the download and the thumbnails flickered in a loop.
class FileThumbnail extends StatefulWidget {
  const FileThumbnail({
    super.key,
    required this.client,
    required this.file,
    this.cancelToken,
  });

  final Client client;
  final File file;
  final CancelToken? cancelToken;

  @override
  State<FileThumbnail> createState() => _FileThumbnailState();
}

class _FileThumbnailState extends State<FileThumbnail> {
  ImageProvider? _image;

  /// Cache key of the in-flight fetch, so the result of a fetch that was
  /// superseded because [FileThumbnail.file] changed while loading is ignored.
  String? _loadingKey;

  @override
  void initState() {
    super.initState();
    final String key = _thumbnailCacheKey(widget.file);
    final ImageProvider? cached = _thumbnailCache.get(key);
    if (cached != null) {
      _image = cached;
    } else {
      _loadingKey = key;
      _fetch(key);
    }
  }

  @override
  void didUpdateWidget(FileThumbnail oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_thumbnailCacheKey(oldWidget.file) ==
        _thumbnailCacheKey(widget.file)) {
      return;
    }
    final String key = _thumbnailCacheKey(widget.file);
    final ImageProvider? cached = _thumbnailCache.get(key);
    setState(() {
      _image = cached;
      _loadingKey = cached == null ? key : null;
    });
    if (cached == null) {
      _fetch(key);
    }
  }

  Future<void> _fetch(String key) async {
    try {
      final List<int> bytes = await widget.client.read(
        widget.file.path!,
        cancelToken: widget.cancelToken,
      );
      final MemoryImage provider = MemoryImage(Uint8List.fromList(bytes));
      _thumbnailCache.put(key, provider);
      if (mounted && _loadingKey == key) {
        setState(() {
          _image = provider;
          _loadingKey = null;
        });
      }
    } catch (_) {
      // Cancelled or unreadable: keep showing the placeholder icon.
    }
  }

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      width: 30,
      height: 30,
      child:
          _image != null
              ? Center(child: Image(image: _image!))
              : const Icon(Icons.image, size: 30),
    );
  }
}
