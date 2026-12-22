"use strict";
print("before invalid syntax");
with ({x: 1}) {
  print(x);
}
