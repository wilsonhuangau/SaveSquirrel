# Host test harness for the SaveSquirrel sysmodule (macOS/Linux). `make` builds build/hosttest-limits (no sanitizers, stack
# watermark) and build/hosttest-asan (ASan+UBSan). Driven by ../../../tools/hosttest.sh.
SRC     := ../source
CC      ?= clang
CFLAGS  := -std=gnu11 -O2 -g -Wall -Wextra -Wno-unused-parameter -fno-omit-frame-pointer -D__HOSTTEST__ -Inxstub -I$(SRC) -I../../../core/host -I../../../core/include
SYS     := $(SRC)/app.c $(SRC)/sync.c $(SRC)/saves.c $(SRC)/json.c $(SRC)/play.c
SHIMDIR := shim
SHIMLIB := build/shim-target/release/libsavesync_hosttest_shim.a
LIBS    := $(SHIMLIB) -lm -lpthread -framework Security -framework CoreFoundation
ifneq ($(shell uname),Darwin)
LIBS    := $(SHIMLIB) -lm -lpthread -ldl
endif

all: build/hosttest-limits build/hosttest-asan

$(SHIMLIB): $(shell find shim/src shim/Cargo.toml ../../../core/src ../../../core/host -type f)
	CARGO_TARGET_DIR=$(CURDIR)/build/shim-target cargo build --release --manifest-path $(SHIMDIR)/Cargo.toml

# sysmodule sources: htmem.h forced in so their heap use is capped; harness/stub/fake files use the plain libc
build/limits/%.o: $(SRC)/%.c htmem.h
	@mkdir -p build/limits
	$(CC) $(CFLAGS) -include htmem.h -c $< -o $@
build/asan/%.o: $(SRC)/%.c htmem.h
	@mkdir -p build/asan
	$(CC) $(CFLAGS) -fsanitize=address,undefined -include htmem.h -c $< -o $@

PLAIN := harness.c fakes.c nxstub/nxstub.c alloc.c
LIM_OBJ  := $(patsubst $(SRC)/%.c,build/limits/%.o,$(SYS))
ASAN_OBJ := $(patsubst $(SRC)/%.c,build/asan/%.o,$(SYS))

build/hosttest-limits: $(LIM_OBJ) $(PLAIN) $(SHIMLIB) ht.h alloc.h
	$(CC) $(CFLAGS) $(LIM_OBJ) $(PLAIN) $(LIBS) -o $@
build/hosttest-asan: $(ASAN_OBJ) $(PLAIN) $(SHIMLIB) ht.h alloc.h
	$(CC) $(CFLAGS) -fsanitize=address,undefined $(ASAN_OBJ) $(PLAIN) $(LIBS) -o $@

clean:
	rm -rf build
.PHONY: all clean
