import 'package:atrium/components/login_dialog.dart';
import 'package:atrium/globals.dart';
import 'package:material_ui/material_ui.dart';

class WelcomeScreen extends StatelessWidget {
  const WelcomeScreen({super.key});

  @override
  Widget build(BuildContext context) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!App().hasToken) {
        showLoginDialog(context, true);
      }
    });

    return const Center(child: Text("Please log in..."));
  }
}
