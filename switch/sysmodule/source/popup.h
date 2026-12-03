/* Modal popup drawn on a temporary vi layer (DESIGN section 6). */
#ifndef SS_POPUP_H
#define SS_POPUP_H

typedef struct {
    const char *id;
    const char *label; /* UTF-8 */
} PopupBtn;

/* Shows the popup and returns the chosen button index. Timeout, B or any failure -> `def`.
 * Input to the application and HOME applets is blocked while shown and always restored. */
int popup_show(const char *title, const char *body, const PopupBtn *btns, int nbtns, int def, int timeout_s);

#endif
