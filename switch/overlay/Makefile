# SaveSquirrel Ultrahand overlay on libultrahand (lib/libultrahand, see VENDORED.md). `make` -> SaveSquirrel.ovl (needs devkitPro + libnx; see build.sh).
.SUFFIXES:
ifeq ($(strip $(DEVKITPRO)),)
$(error "Please set DEVKITPRO in your environment. export DEVKITPRO=<path to>/devkitpro")
endif

TOPDIR ?= $(CURDIR)
include $(DEVKITPRO)/libnx/switch_rules

APP_TITLE   := 囤囤鼠
APP_AUTHOR  := NX Zoo
APP_VERSION := 0.2.0

TARGET   := SaveSquirrel
BUILD    := build
SOURCES  := source
DATA     :=
INCLUDES := source

NO_ICON := 1

# libultrahand adds its common/, libultra/ and libtesla/ sources and include dirs to SOURCES / INCLUDES
include $(TOPDIR)/lib/libultrahand/ultrahand.mk

ARCH     := -march=armv8-a+simd+crc+crypto -mtune=cortex-a57 -mtp=soft -fPIE
CFLAGS   := -g -Wall -O2 -ffunction-sections -fdata-sections -fomit-frame-pointer -fno-strict-aliasing $(ARCH) $(DEFINES)
CFLAGS   += $(INCLUDE) -D__SWITCH__ -DAPP_VERSION="\"$(APP_VERSION)\""
# libultrahand options: overlay UI config dir, widget, smaller binary via exception wrapping (wraps below)
CFLAGS   += -DUI_OVERRIDE_PATH="\"/config/SaveSquirrel/ui/\"" -DUSING_WIDGET_DIRECTIVE=1 -DUSE_EXCEPTION_WRAP=1
CXXFLAGS := $(CFLAGS) -fno-exceptions -fno-rtti -std=c++26 -Wno-dangling-else -fno-unwind-tables -fno-asynchronous-unwind-tables
ASFLAGS  := -g $(ARCH)
LDFLAGS   = -specs=$(DEVKITPRO)/libnx/switch.specs -g $(ARCH) -Wl,-Map,$(notdir $*.map) -Wl,--as-needed -Wl,--gc-sections \
            -Wl,-wrap,__cxa_throw -Wl,-wrap,_Unwind_Resume -Wl,-wrap,__gxx_personality_v0
LIBS     := -lcurl -lz -lminizip -lmbedtls -lmbedx509 -lmbedcrypto -lnx
LIBDIRS  := $(PORTLIBS) $(LIBNX)

ifneq ($(BUILD),$(notdir $(CURDIR)))

export OUTPUT  := $(CURDIR)/$(TARGET)
export TOPDIR  := $(CURDIR)
export VPATH   := $(foreach dir,$(SOURCES),$(CURDIR)/$(dir))
export DEPSDIR := $(CURDIR)/$(BUILD)

CFILES   := $(foreach dir,$(SOURCES),$(notdir $(wildcard $(dir)/*.c)))
CPPFILES := $(foreach dir,$(SOURCES),$(notdir $(wildcard $(dir)/*.cpp)))
SFILES   := $(foreach dir,$(SOURCES),$(notdir $(wildcard $(dir)/*.s)))

ifeq ($(strip $(CPPFILES)),)
	export LD := $(CC)
else
	export LD := $(CXX)
endif

export OFILES := $(CPPFILES:.cpp=.o) $(CFILES:.c=.o) $(SFILES:.s=.o)
export INCLUDE := $(foreach dir,$(INCLUDES),-I$(CURDIR)/$(dir)) \
                  $(foreach dir,$(LIBDIRS),-I$(dir)/include) \
                  -I$(CURDIR)/$(BUILD)
export LIBPATHS := $(foreach dir,$(LIBDIRS),-L$(dir)/lib)

export NROFLAGS += --nacp=$(CURDIR)/$(TARGET).nacp

.PHONY: $(BUILD) clean all

all: $(BUILD)

$(BUILD):
	@[ -d $@ ] || mkdir -p $@
	@$(MAKE) --no-print-directory -C $(BUILD) -f $(CURDIR)/Makefile

clean:
	@echo clean ...
	@rm -fr $(BUILD) $(TARGET).nro $(TARGET).nacp $(TARGET).elf $(TARGET).ovl

else

.PHONY: all

DEPENDS := $(OFILES:.o=.d)

all: $(TOPDIR)/$(TARGET).ovl

$(TOPDIR)/$(TARGET).ovl: $(OUTPUT).nro
	@cp $< $@
	@printf 'ULTR' >> $@
	@echo built ... $(notdir $@)

$(OUTPUT).nro: $(OUTPUT).elf $(OUTPUT).nacp
$(OUTPUT).elf: $(OFILES)

-include $(DEPENDS)

endif
