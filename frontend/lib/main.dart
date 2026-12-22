import 'package:atrium/components/davs_list.dart';
import 'package:atrium/components/explorer.dart';
import 'package:atrium/components/system_info.dart';
import 'package:atrium/components/users_list.dart';
import 'package:atrium/components/welcome_screen.dart';
import 'package:atrium/models/dav.dart';
import 'package:atrium/models/explore_config.dart';
import 'package:atrium/theme.dart';
import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:atrium/i18n.dart';
import 'package:flutter_localizations/flutter_localizations.dart'
    hide GlobalMaterialLocalizations;
import 'package:provider/provider.dart';

import 'components/apps_list.dart';
import 'globals.dart';
import 'package:atrium/platform/mobile.dart'
    if (dart.library.html) 'package:atrium/platform/web.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await App().init();
  setExploreMode();
  runApp(ChangeNotifierProvider.value(value: App(), child: const MyApp()));
}

class MyApp extends StatelessWidget {
  const MyApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      builder: (context, child) {
        return SafeArea(
          top: false,
          bottom: true,
          // Legacy packages (flutter_colorpicker, pdfx) still render with
          // package:flutter/material; bridge the material_ui theme and
          // localizations so their Theme.of/MaterialLocalizations.of resolve
          // against this app's theme instead of a fallback one. This is the
          // official migration utility (material_ui README Step 3); it is
          // intentionally deprecated as a temporary aid, so the info is
          // expected and removed once those dependencies migrate.
          // ignore: deprecated_member_use
          child: MaterialUiCompatibilityBridge(child: child!),
        );
      },
      title: 'atrium',
      home: const HomePage(),
      localizationsDelegates: const [
        MyLocalizationsDelegate(),
        ...GlobalMaterialLocalizations.delegates,
        GlobalWidgetsLocalizations.delegate,
      ],
      supportedLocales: const [Locale('en', ''), Locale('fr', '')],
      themeMode: ThemeMode.system,
      theme: buildLightTheme(context),
      darkTheme: buildDarkTheme(),
    );
  }
}

class HomePage extends StatefulWidget {
  const HomePage({super.key});

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  int _selectedIndex = 0;
  late PageController _pageController;

  @override
  void initState() {
    super.initState();
    _pageController = PageController();
  }

  @override
  void dispose() {
    _pageController.dispose();
    super.dispose();
  }

  void _onItemTapped(int index) {
    setState(() {
      _selectedIndex = index;
      _pageController.animateToPage(
        index,
        duration: const Duration(milliseconds: 250),
        curve: Curves.easeOut,
      );
    });
  }

  @override
  Widget build(BuildContext context) {
    return Consumer<App>(
      builder: (context, app, child) {
        if (app.isExploreMode && app.exploreConfig != null) {
          if (!kDebugMode) App().prefs.hostname = Uri.base.origin;
          return Scaffold(
            body: Explorer(
              dav: DavModel(
                id: 0,
                host: app.exploreConfig!.dav,
                name: app.exploreConfig!.path
                    .split("/")
                    .lastWhere((e) => e.isNotEmpty),
                writable: app.exploreConfig!.writable,
              ),
              initialPath: app.exploreConfig!.path,
            ),
          );
        }
        // Reset index on logout
        if (!app.hasToken) _selectedIndex = 0;
        return Scaffold(
          bottomNavigationBar: app.hasToken
              ? BottomNavigationBar(
                  onTap: _onItemTapped,
                  currentIndex: _selectedIndex,
                  selectedItemColor: Colors.amber[900],
                  unselectedItemColor: Colors.grey.shade600,
                  items: <BottomNavigationBarItem>[
                    BottomNavigationBarItem(
                      icon: const Icon(Icons.apps),
                      label: tr(context, "apps"),
                    ),
                    BottomNavigationBarItem(
                      icon: const Icon(Icons.folder_open),
                      label: tr(context, "files"),
                    ),
                    if (app.hasToken && app.isAdmin) ...[
                      BottomNavigationBarItem(
                        icon: const Icon(Icons.monitor_heart),
                        label: tr(context, "system_information"),
                      ),
                      BottomNavigationBarItem(
                        icon: const Icon(Icons.group),
                        label: tr(context, "users"),
                      ),
                    ],
                  ],
                )
              : null,
          body: PageView(
            controller: _pageController,
            onPageChanged: (index) {
              setState(() => _selectedIndex = index);
            },
            children: <Widget>[
              if (app.hasToken) ...[
                const AppsList(),
                const DavsList(),
              ] else
                const WelcomeScreen(),
              if (app.hasToken && app.isAdmin) ...[
                const SystemInfo(),
                const UsersList(),
              ],
            ],
          ),
        );
      },
    );
  }
}

void setExploreMode() {
  final uri = Uri.base;
  if (uri.path.endsWith('/explore')) {
    App().isExploreMode = true;
    final token = uri.queryParameters['token'];
    final xsrfToken = uri.queryParameters['xsrf_token'];
    final dav = uri.queryParameters['dav'];
    final path = uri.queryParameters['path'];
    final writable = uri.queryParameters['writable'] == "true";
    if (token != null) {
      setCookie("ATRIUM_AUTH", token);
      App().cookie = "ATRIUM_AUTH=$token";
    }
    if (xsrfToken != null) {
      App().xsrfToken = xsrfToken;
    }
    if (dav != null && path != null) {
      App().exploreConfig = ExploreConfig(
        dav: dav,
        path: path,
        writable: writable,
      );
    }
    removeQueryWithoutReload();
  }
}
