import 'package:atrium/models/app.dart';
import 'package:flutter/widgets.dart';

class DavModel implements Model {
  DavModel({
    required this.id,
    this.host = "",
    this.directory = "/tmp",
    this.writable = true,
    this.name = "",
    this.icon = "folder",
    this.color = const Color(0xFF4a5bbc),
    this.secured = false,
    this.allowSymlinks = false,
    this.roles = const ["ADMINS", "USERS"],
    this.passphrase = "",
  });

  int id;
  @override
  String host;
  String directory;
  bool writable;
  String name;
  @override
  String icon;
  @override
  Color color;
  bool secured;
  bool allowSymlinks;
  List<String> roles;
  String? passphrase;
  bool isDeleting = false;

  factory DavModel.fromJson(Map<String, dynamic> json) => DavModel(
    id: json['id'],
    host: json['host'],
    directory: json['directory'],
    writable: json['writable'] ?? false,
    name: json['name'],
    icon: json['icon'] != "" ? json['icon'] : "folder",
    color: Color(json['color']),
    secured: json['secured'] ?? false,
    allowSymlinks: json['allow_symlinks'] ?? false,
    roles: json['roles'] != null
        ? List.castFrom<dynamic, String>(json['roles'])
        : [],
    passphrase: json['passphrase'] ?? "",
  );

  Map<String, dynamic> toJson() {
    final data = <String, dynamic>{};
    data['id'] = id;
    data['host'] = host;
    data['directory'] = directory;
    data['writable'] = writable;
    data['name'] = name;
    data['icon'] = icon;
    data['color'] = color.toARGB32();
    data['secured'] = secured;
    data['allow_symlinks'] = allowSymlinks;
    data['roles'] = roles;
    data['passphrase'] = passphrase;
    return data;
  }
}
