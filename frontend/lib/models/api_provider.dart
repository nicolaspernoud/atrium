import 'package:atrium/models/app.dart';
import 'package:atrium/models/dav.dart';
import 'package:atrium/models/pathitem.dart';
import 'package:atrium/models/share_response.dart';
import 'package:atrium/models/sysinfo.dart';
import 'package:atrium/models/user.dart';
import 'package:atrium/platform/mobile.dart'
    if (dart.library.html) 'package:atrium/platform/web.dart';
import 'package:dio/dio.dart';
import 'package:flutter/foundation.dart';

import '../globals.dart';

class InterceptorsWrapper extends QueuedInterceptorsWrapper {
  @override
  void onRequest(RequestOptions options, RequestInterceptorHandler handler) {
    if (!kIsWeb) {
      options.headers["cookie"] = App().cookie;
    }
    options.headers["xsrf-token"] = App().xsrfToken;
    super.onRequest(options, handler);
  }

  @override
  void onError(DioException err, ErrorInterceptorHandler handler) {
    if (err.response != null &&
        (err.response!.statusCode == 401 || err.response!.statusCode == 403)) {
      App().cookie = "";
    }
    super.onError(err, handler);
  }
}

class ApiProvider {
  late Dio _dio;

  final BaseOptions options = BaseOptions(
    baseUrl: App().prefs.hostname,
    receiveTimeout: const Duration(seconds: 10),
    contentType: Headers.jsonContentType,
  );
  static final ApiProvider _instance = ApiProvider._internal();

  factory ApiProvider() => _instance;

  ApiProvider._internal() {
    _dio = newDio(options);
    _dio.interceptors.add(InterceptorsWrapper());
  }

  Future<void> login(String login, String password) async {
    _dio.options.baseUrl = App().prefs.hostname;
    final request = {"login": login, "password": password};
    final response = await _dio.post('/auth/local', data: request);
    final cookies = response.headers.map['set-cookie'];
    if (response.statusCode == 200) {
      if (cookies != null && cookies.isNotEmpty) {
        final authCookie = cookies[0];
        App().cookie = authCookie.split(";")[0];
      } else {
        App().cookie = "ATRIUM_AUTH=DUMMY_COOKIE_REAL_ONE_FROM_BROWSER";
      }
      App().isAdmin = response.data["is_admin"];
      App().xsrfToken = response.data["xsrf_token"];
      App().prefs.username = login;
    }
  }

  Future<void> logout() async {
    _dio.options.baseUrl = App().prefs.hostname;
    final response = await _dio.get('/auth/logout');
    if (response.statusCode == 200) {
      App().cookie = "";
      App().isAdmin = false;
      App().xsrfToken = "";
      App().prefs.username = "UNLOGGED_USER";
    }
  }

  Future<bool> hasOIDC() async {
    _dio.options.baseUrl = App().prefs.hostname;
    try {
      await _dio.get('/auth/oauth2available');
    } on DioException catch (_) {
      return false;
    }
    return true;
  }

  Future<ShareResponseModel?> getShareToken(
    String hostname,
    String path, {
    String shareWith = "",
    int? shareForDays,
    bool? writable,
  }) async {
    _dio.options.baseUrl = App().prefs.hostname;
    final Map<String, dynamic> request = {"hostname": hostname, "path": path};
    if (shareForDays != null) {
      request.addAll({"share_with": shareWith, "share_for_days": shareForDays});
    }
    if (writable != null) {
      request.addAll({"writable": writable});
    }
    final response = await _dio.post(
      '/api/user/get_share_token',
      data: request,
    );
    return ShareResponseModel.fromJson(response.data);
  }

  Future<List<AppModel>> listApps() async {
    final response = await _dio.get('/api/user/list_services');
    return (response.data[0] as List).map((e) => AppModel.fromJson(e)).toList();
  }

  Future<List<DavModel>> listDavs() async {
    final response = await _dio.get('/api/user/list_services');
    return (response.data[1] as List).map((e) => DavModel.fromJson(e)).toList();
  }

  Future<UserModel> whoAmI() async {
    final response = await _dio.get('/api/user/whoami');
    return UserModel.fromJson(response.data);
  }

  Future<List<AppModel>> getApps() async {
    final response = await _dio.get('/api/admin/apps');
    return (response.data as List).map((e) => AppModel.fromJson(e)).toList();
  }

  Future<void> deleteApp(int id) async {
    await _dio.delete('/api/admin/apps/$id');
    await _reloadConfigurationAndWaitUntilReady();
  }

  Future<void> createApp(AppModel app) async {
    await _dio.post('/api/admin/apps', data: app);
    await _reloadConfigurationAndWaitUntilReady();
  }

  Future<List<DavModel>> getDavs() async {
    final response = await _dio.get('/api/admin/davs');
    return (response.data as List).map((e) => DavModel.fromJson(e)).toList();
  }

  Future<void> deleteDav(int id) async {
    await _dio.delete('/api/admin/davs/$id');
    await _reloadConfigurationAndWaitUntilReady();
  }

  Future<void> createDav(DavModel dav) async {
    await _dio.post('/api/admin/davs', data: dav);
    await _reloadConfigurationAndWaitUntilReady();
  }

  Future<List<UserModel>> getUsers() async {
    final response = await _dio.get('/api/admin/users');
    return (response.data as List).map((e) => UserModel.fromJson(e)).toList();
  }

  Future<void> deleteUser(String login) async {
    await _dio.delete('/api/admin/users/$login');
    await _reloadConfigurationAndWaitUntilReady();
  }

  Future<void> createUser(UserModel user) async {
    await _dio.post('/api/admin/users', data: user);
    await _reloadConfigurationAndWaitUntilReady();
  }

  Future<DiskInfo> getDiskInfo(DavModel dav) async {
    final response = await _dio.get('${modelUrl(dav)}?diskusage');
    return DiskInfo.fromJson(response.data);
  }

  Future<List<PathItem>> searchDav(
    DavModel dav,
    String dirPath,
    String query,
  ) async {
    final response = await _dio.get('${modelUrl(dav)}$dirPath?q=$query');
    return (response.data as List).map((e) => PathItem.fromJson(e)).toList();
  }

  Future<SysInfo> getSysInfo() async {
    final response = await _dio.get('/api/user/system_info');
    return SysInfo.fromJson(response.data);
  }

  Future<Response> _reloadConfigurationAndWaitUntilReady() async {
    await _dio.get('/reload');
    await Future.delayed(const Duration(seconds: 1));
    const int maxRetries = 100;
    int retries = 0;
    while (retries < maxRetries) {
      try {
        Response response = await _dio.get("/healthcheck");
        return response;
      } catch (e) {
        retries++;
        await Future.delayed(const Duration(seconds: 2));
      }
    }
    throw Exception('Request failed after $maxRetries retries');
  }
}

String modelUrl(Model mdl) {
  if (mdl.host.contains(App().prefs.hostnameHost)) {
    return "${App().prefs.hostnameScheme}://${mdl.host}${App().prefs.hostnamePort != null ? ":${App().prefs.hostnamePort}" : ""}";
  }
  return "${App().prefs.hostnameScheme}://${mdl.host}.${App().prefs.hostnameHost}${App().prefs.hostnamePort != null ? ":${App().prefs.hostnamePort}" : ""}";
}

String escapePath(String path) {
  return Uri.encodeFull(path).replaceAll("'", "%27");
}
