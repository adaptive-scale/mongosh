try { load('/nonexistent/x.js') } catch (e) { print(e.code, e.errno, e.syscall, e.path, e.message) }
