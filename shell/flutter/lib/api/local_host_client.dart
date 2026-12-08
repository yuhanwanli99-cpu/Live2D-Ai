import 'package:http/http.dart' as http;

/// 本地宿主只接受来自同一地址的写请求。
class LocalHostClient extends http.BaseClient {
  LocalHostClient(this.base);
  final Uri base;
  final http.Client _client = http.Client();

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) {
    if (request.url.origin != base.origin) {
      throw ArgumentError('请求地址与本地宿主不一致');
    }
    request.followRedirects = false;
    request.headers['Origin'] = base.origin;
    return _client.send(request);
  }

  @override
  void close() => _client.close();
}
