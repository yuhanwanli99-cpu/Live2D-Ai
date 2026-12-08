import '../../app/desktop_io.dart';

Future<({String? dataUrl, String? error})> pickPersonaCardFile() =>
    pickFileDataUrl({'png': 'image/png', 'json': 'application/json'}, '角色卡');
