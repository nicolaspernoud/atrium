import 'dart:math';
import 'package:material_ui/material_ui.dart';

Color colorFromPercent(double? percent) {
  if (percent == null) return Colors.grey;
  if (percent > 0.80) return Colors.red;
  if (percent > 0.70) return Colors.orange;
  if (percent > 0.60) return Colors.yellow;
  return Colors.green;
}

String generateRandomString(int length) {
  final random = Random();
  const availableChars =
      'AaBbCcDdEeFfGgHhIiJjKkLlMmNnOoPpQqRrSsTtUuVvWwXxYyZz1234567890';
  return List.generate(
    length,
    (index) => availableChars[random.nextInt(availableChars.length)],
  ).join();
}

enum FileType { text, document, image, media, pdf, other }

const _textExtensions = {
  "csv",
  "json",
  "log",
  "md",
  "nfo",
  "py",
  "sh",
  "srt",
  "txt",
  "yaml",
  "yml",
};
const _documentExtensions = {
  "docx",
  "doc",
  "odt",
  "xlsx",
  "xls",
  "ods",
  "pptx",
  "ppt",
  "opd",
};
const _imageExtensions = {
  "apng",
  "avif",
  "bmp",
  "cur",
  "gif",
  "ico",
  "jfif",
  "jpeg",
  "jpg",
  "pjp",
  "pjpeg",
  "png",
  "svg",
  "tif",
  "tiff",
  "webp",
};
const _mediaExtensions = {
  "mp3",
  "wav",
  "ogg",
  "mp4",
  "avi",
  "mkv",
  "m4v",
  "webm",
};

FileType fileTypeFromExt(String ext) {
  if (ext == "pdf") return FileType.pdf;
  if (_textExtensions.contains(ext)) return FileType.text;
  if (_documentExtensions.contains(ext)) return FileType.document;
  if (_imageExtensions.contains(ext)) return FileType.image;
  if (_mediaExtensions.contains(ext)) return FileType.media;
  return FileType.other;
}

bool isSmallVertical(BuildContext context) {
  final mq = MediaQuery.of(context);
  return mq.orientation == Orientation.landscape && mq.size.height < 850;
}
