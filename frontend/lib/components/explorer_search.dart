import 'package:atrium/i18n.dart';
import 'package:atrium/models/api_provider.dart';
import 'package:atrium/models/dav.dart';
import 'package:atrium/models/pathitem.dart';
import 'package:material_ui/material_ui.dart';

/// Search bar shown in the explorer app bar: it queries the WebDAV server for
/// paths matching the query and closes with the selected path (a folder gets a
/// trailing "/").
class ExplorerSearchDelegate extends SearchDelegate {
  DavModel dav;
  String dirPath;
  ExplorerSearchDelegate(this.dav, this.dirPath);

  @override
  List<Widget>? buildActions(BuildContext context) => [
    IconButton(
      onPressed: () {
        query = '';
      },
      icon: const Icon(Icons.clear),
    ),
  ];

  @override
  Widget? buildLeading(BuildContext context) => IconButton(
    onPressed: () => close(context, null),
    icon: const Icon(Icons.arrow_back),
  );

  @override
  Widget buildSuggestions(BuildContext context) {
    if (query.length < 3) {
      return Center(child: Text(tr(context, "at_least_3_chars")));
    }
    return FutureBuilder<List<PathItem>>(
      future: ApiProvider()
          .searchDav(dav, dirPath, query)
          .then(
            (value) => value
                .where(
                  (element) =>
                      element.name.toLowerCase().contains(query.toLowerCase()),
                )
                .toList(),
          ),
      builder: (BuildContext context, AsyncSnapshot<List<PathItem>> snapshot) {
        Widget child;
        if (snapshot.hasData) {
          child = ListView.builder(
            itemCount: snapshot.data!.length,
            itemBuilder: (context, index) {
              final suggestion = snapshot.data![index];
              return ListTile(
                leading: Icon(
                  suggestion.pathType == PathType.dir
                      ? Icons.folder
                      : Icons.file_present_rounded,
                  size: 30,
                ),
                title: Text(suggestion.name),
                onTap: () {
                  close(
                    context,
                    "$dirPath${suggestion.name}${suggestion.pathType == PathType.dir ? "/" : ""}",
                  );
                },
              );
            },
          );
        } else if (snapshot.hasError) {
          child = Padding(
            padding: const EdgeInsets.only(top: 16),
            child: Text('Error: ${snapshot.error}'),
          );
        } else {
          child = const SizedBox(
            width: 60,
            height: 60,
            child: CircularProgressIndicator(),
          );
        }
        return Center(child: child);
      },
    );
  }

  @override
  Widget buildResults(BuildContext context) {
    return buildSuggestions(context);
  }
}
