class ShareResponseModel {
  ShareResponseModel({this.token = "", this.xsrfToken = ""});

  String token;
  String xsrfToken;

  factory ShareResponseModel.fromJson(Map<String, dynamic> json) =>
      ShareResponseModel(token: json['token'], xsrfToken: json['xsrf_token']);

  Map<String, dynamic> toJson() {
    final data = <String, dynamic>{};
    data['token'] = token;
    data['xsrf_token'] = xsrfToken;
    return data;
  }
}
