"""Serves a folder for the installer tests, writes down what was asked, and breaks off a file that has a ".cut"
file beside it halfway through.

  python installer-test-server.py FOLDER PORT_FILE LOG_FILE
"""

import http.server
import os
import sys

root, port_file, log = sys.argv[1:]


class Files(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args):
        super().__init__(*args, directory=root)

    def log_message(self, *args):
        with open(log, "a") as file:
            file.write(self.path + "\n")

    def copyfile(self, source, out):
        if os.path.exists(self.translate_path(self.path) + ".cut"):
            out.write(source.read(os.fstat(source.fileno()).st_size // 2))
            self.close_connection = True
        else:
            super().copyfile(source, out)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Files)
with open(port_file, "w") as file:
    file.write(str(server.server_address[1]))
server.serve_forever()
