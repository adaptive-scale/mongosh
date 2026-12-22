try { load('hunt_no_such_file.js') } catch (e) { print(/open '\//.test(e.message), e.code) }
