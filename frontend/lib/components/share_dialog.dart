import 'package:atrium/components/async_button.dart';
import 'package:atrium/components/file_utils.dart';
import 'package:atrium/i18n.dart';
import 'package:atrium/models/api_provider.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:webdav_client/webdav_client.dart';

enum ShareFolderMode { zip, explorer, html }

Future<void> showShareDialog(
  BuildContext context,
  String url,
  File file,
  Client client,
  bool writable,
) {
  return showDialog(
    context: context,
    builder: (BuildContext context) => ShareDialog(url, file, client, writable),
  );
}

class ShareDialog extends StatefulWidget {
  final String url;
  final File file;
  final Client client;
  final bool writable;
  const ShareDialog(
    this.url,
    this.file,
    this.client,
    this.writable, {
    super.key,
  });

  @override
  State<ShareDialog> createState() => _ShareDialogState();
}

class _ShareDialogState extends State<ShareDialog> {
  String _shareWith = "";
  double _shareForDays = 10;
  late bool _isDir;
  ShareFolderMode shareFolderMode = ShareFolderMode.zip;
  bool _writable = false;

  @override
  void initState() {
    super.initState();
    _isDir = widget.file.isDir != null && widget.file.isDir!;
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      content: SizedBox(
        width: 350,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              TextFormField(
                initialValue: _shareWith,
                decoration: InputDecoration(
                  labelText: tr(context, "share_with"),
                ),
                onChanged: (value) {
                  _shareWith = value;
                },
              ),
              Row(
                children: [
                  Text(
                    '${tr(context, "days")}: $_shareForDays',
                    style: const TextStyle(fontSize: 12),
                  ),
                  Slider(
                    value: _shareForDays,
                    max: 100,
                    min: 0,
                    divisions: 10,
                    label: _shareForDays.round().toString(),
                    onChanged: (double value) {
                      setState(() {
                        _shareForDays = value;
                      });
                    },
                  ),
                ],
              ),
              if (_isDir)
                RadioGroup<ShareFolderMode>(
                  groupValue: shareFolderMode,
                  onChanged: (ShareFolderMode? value) {
                    setState(() {
                      shareFolderMode = value!;
                    });
                  },
                  child: Column(
                    children: <Widget>[
                      ListTile(
                        title: Text(tr(context, "download_folder_as_zip")),
                        dense: true,
                        leading: const Radio<ShareFolderMode>(
                          value: ShareFolderMode.zip,
                        ),
                      ),
                      ListTile(
                        title: Text(tr(context, "share_folder_view")),
                        dense: true,
                        leading: const Radio<ShareFolderMode>(
                          value: ShareFolderMode.explorer,
                        ),
                      ),
                      if (shareFolderMode == ShareFolderMode.explorer)
                        if (widget.writable)
                          Row(
                            mainAxisAlignment: MainAxisAlignment.center,
                            children: [
                              Checkbox(
                                value: _writable,
                                onChanged: (bool? newValue) {
                                  setState(() {
                                    _writable = newValue!;
                                  });
                                },
                              ),
                              Flexible(
                                child: Text(
                                  tr(context, "write_access"),
                                  style: const TextStyle(fontSize: 12.0),
                                ),
                              ),
                            ],
                          ),
                      ListTile(
                        title: Text(tr(context, "download_folder_as_html")),
                        dense: true,
                        leading: const Radio<ShareFolderMode>(
                          value: ShareFolderMode.html,
                        ),
                      ),
                    ],
                  ),
                ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Padding(
            padding: const EdgeInsets.all(12.0),
            child: Text(tr(context, "cancel")),
          ),
        ),
        AsyncButton(
          buttonText: "OK",
          onPressed: (_shareForDays == 0)
              ? null
              : () async {
                  try {
                    var text = "";
                    switch (shareFolderMode) {
                      case ShareFolderMode.zip:
                        text = await downloadSingleFile(widget.file.path!);
                        break;
                      case ShareFolderMode.explorer:
                        text = await exploreFolder(widget.file, _writable);
                        break;
                      case ShareFolderMode.html:
                        text = await downloadFolderAsHTMLList(widget.file);
                        break;
                    }
                    await Clipboard.setData(ClipboardData(text: text));
                    if (!context.mounted) return;
                    ScaffoldMessenger.of(context).showSnackBar(
                      SnackBar(content: Text(tr(context, "share_url_copied"))),
                    );
                  } on Exception {
                    if (!mounted) return;
                    ScaffoldMessenger.of(context).showSnackBar(
                      SnackBar(
                        content: Text(tr(context, "failed_share_token")),
                      ),
                    );
                  }
                  if (!mounted) return;
                  Navigator.pop(context);
                },
        ),
      ],
    );
  }

  Future<String> downloadSingleFile(String path) async {
    var shareResponse = await ApiProvider().getShareToken(
      widget.url.split("://")[1].split(":")[0],
      path,
      shareWith: _shareWith,
      shareForDays: _shareForDays.round(),
    );
    var shareUrl =
        '${widget.url}${escapePath(path)}?token=${shareResponse!.token}';
    return shareUrl;
  }

  Future<String> exploreFolder(File file, bool writable) async {
    var dav = widget.url.split("://")[1].split(":")[0];
    var shareResponse = await ApiProvider().getShareToken(
      dav,
      file.path!,
      shareWith: _shareWith,
      shareForDays: _shareForDays.round(),
      writable: writable,
    );
    var explorerUrl =
        '${ApiProvider().options.baseUrl}/explore?token=${Uri.encodeQueryComponent(shareResponse!.token)}&xsrf_token=${shareResponse.xsrfToken}&dav=$dav&path=${Uri.encodeComponent(file.path!)}&writable=$writable';
    return explorerUrl;
  }

  Future<String> downloadFolderAsHTMLList(
    File file, {
    int recursionLevel = 0,
  }) async {
    var files = await widget.client.readDir(file.path!);
    files.sort(foldersFirstThenAlphabetically);

    Future<String> fileList(File file) async {
      String content;
      if (recursionLevel < 2 && file.isDir != null && file.isDir!) {
        content = await downloadFolderAsHTMLList(
          file,
          recursionLevel: recursionLevel + 1,
        );
      } else {
        var url = await downloadSingleFile(file.path!);
        content =
            '${file.isDir ?? false ? "📁 " : ""}<a href="$url">${file.name}</a>';
      }
      return '<li>$content</li>';
    }

    List<Future<String>> futures = List.generate(files.length, (index) {
      return fileList(files[index]);
    });

    List<String> htmlFiles = await Future.wait(futures);

    var folderAsHTML = '📁 ${file.name}<ul>${htmlFiles.join("\n")}</ul>';
    // Create an html list with those urls
    if (recursionLevel == 0) {
      folderAsHTML = '<html><body>$folderAsHTML</body></html>';
    }
    return folderAsHTML;
  }
}
