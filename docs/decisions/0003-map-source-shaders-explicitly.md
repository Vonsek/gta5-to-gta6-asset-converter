# Map source shaders to template shaders explicitly

A replacement names, for every source shader, the template shader it goes to (its shader mapping), and the converter refuses a source shader without one. Template shaders carry no role the converter can read, and guessing a body or screen shader from vertex counts or order would bind the wrong material without an error.
