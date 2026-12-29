box::use(./mod, ../utils/strings[pad], app/models)
box::use(s = ../../utils/strings[pad, trim = strip], stats[median], )
box::use(
  # Local modules
  ./mod,
  app/models
)
box::use(app/models, a / b * 2, x / 2, f(a / b), a / b / c(), x/y[z / w])
use(app / models)
other::use(app / models)
box:::use(app / models)
box::other(app / models)
box::use(
  app/models/regression/linear,
  app/models/regression/logistic,
  app/plots
)
box::use(
  app / # comment
    models
)
