def outer():
    def inner():
        pass
    inner()

def sibling():
    inner()
