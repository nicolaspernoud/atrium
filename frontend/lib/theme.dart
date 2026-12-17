import 'package:material_ui/material_ui.dart';

ThemeData buildLightTheme(BuildContext context) {
  return ThemeData(
    colorScheme: ColorScheme.fromSeed(
      seedColor: Colors.indigo,
      surface: Colors.grey.shade50,
      surfaceTint: Colors.white,
    ),
    cardTheme: const CardThemeData(elevation: 2),
    appBarTheme: AppBarTheme(
      backgroundColor: Colors.indigo,
      foregroundColor: Colors.grey.shade50,
      elevation: 4,
      shadowColor: Theme.of(context).shadowColor,
    ),
  );
}

ThemeData buildDarkTheme() {
  return ThemeData(
    colorScheme: ColorScheme.fromSeed(
      seedColor: Colors.indigo,
      brightness: Brightness.dark,
    ),
    cardTheme: const CardThemeData(elevation: 2),
    appBarTheme: const AppBarTheme(
      backgroundColor: Colors.indigo,
      elevation: 4,
    ),
  );
}
