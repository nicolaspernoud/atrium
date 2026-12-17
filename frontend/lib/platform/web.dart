import 'package:web/web.dart' as web;

import 'package:atrium/globals.dart';
import 'package:dio/browser.dart';
import 'package:dio/dio.dart';
import 'package:file_picker/file_picker.dart';
import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:webdav_client/webdav_client.dart' as webdav;
import 'package:atrium/models/api_provider.dart';

class NotificationsPlugin {}

// Create new client configured for web
webdav.Client newExplorerClient(
  String uri, {
  String user = '',
  String password = '',
  bool debug = false,
}) {
  var client = webdav.newClient(
    uri,
    user: user,
    password: password,
    debug: debug,
  );
  var adapter = HttpClientAdapter() as BrowserHttpClientAdapter;
  adapter.withCredentials = true;
  client.c.httpClientAdapter = adapter;
  client.c.interceptors.add(
    QueuedInterceptorsWrapper(
      onRequest:
          (RequestOptions requestOptions, RequestInterceptorHandler handler) {
            requestOptions.headers["xsrf-token"] = App().xsrfToken;
            handler.next(requestOptions);
          },
    ),
  );
  return client;
}

Dio newDio(BaseOptions options) {
  var dio = Dio(options);
  var adapter = HttpClientAdapter() as BrowserHttpClientAdapter;
  adapter.withCredentials = true;
  dio.httpClientAdapter = adapter;
  return dio;
}

Future<void> download(
  String url,
  webdav.Client client,
  webdav.File file,
  BuildContext context,
) async {
  var shareResponse = await ApiProvider().getShareToken(
    url.split("://")[1].split(":")[0],
    file.path!,
  );
  web.HTMLAnchorElement()
    ..href = '$url${escapePath(file.path!)}?token=${shareResponse!.token}'
    ..click();
}

Future<void> upload(
  String destPath,
  PlatformFile file,
  webdav.Client client,
  Function(int, int)? onProgress,
  CancelToken cancelToken,
) async {
  var path = "$destPath${file.name}";
  client.c.options.contentType = "application/octet-stream";
  await client.c.wdWriteWithStream(
    client,
    path,
    file.readAsByteStream(),
    await file.length() ?? 0,
    onProgress: onProgress,
    cancelToken: cancelToken,
  );
}

void openIdConnectLogin(BuildContext context) {
  web.window.open(
    '${App().prefs.hostname}/auth/oauth2login',
    "Auth",
    "width=400, height=500, scrollbars=yes",
  );

  web.window.onMessage.listen((event) {
    String xsrfToken = event.data
        .toString()
        .split('xsrf_token=')[1]
        .split('&')[0];
    bool isAdmin =
        event.data.toString().split('is_admin=')[1].split('&')[0] == "true";
    String username = event.data.toString().split('user=')[1].split('&')[0];
    if (xsrfToken.isNotEmpty) {
      App().cookie = "ATRIUM_AUTH=DUMMY_COOKIE_REAL_ONE_FROM_BROWSER";
      App().isAdmin = isAdmin;
      App().xsrfToken = xsrfToken;
      App().prefs.username = username;
      if (!context.mounted) return;
      Navigator.pop(context, 'OK');
    }
  });
}

void redirectToAppAfterAuth() {
  final cookie = web.document.cookie;
  if (cookie.isNotEmpty) {
    final entity = cookie.split("; ").map((item) {
      final split = item.split("=");
      return MapEntry(split[0], split[1]);
    });
    final cookieMap = Map.fromEntries(entity);
    if (cookieMap.containsKey("ATRIUM_REDIRECT")) {
      var redirectTo = cookieMap["ATRIUM_REDIRECT"]!;
      web.window.location.href = redirectTo;
    }
  }
}

bool isWebDesktop() {
  return kIsWeb &&
      !web.window.navigator.userAgent.contains("Safari/6") &&
      defaultTargetPlatform != TargetPlatform.android;
}

void setCookie(String name, String value) {
  web.document.cookie =
      "$name=$value; domain=.${Uri.base.host}; path=/; SameSite=Lax";
}

void removeQueryWithoutReload() {
  final uri = Uri.base;
  final cleanUri = uri.replace(queryParameters: {});
  web.window.history.replaceState(null, '', cleanUri.toString());
}
