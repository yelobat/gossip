;;; gossip-sessions.el --- The sessions of Claude Code, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; What goes on in the sessions of Claude Code on this computer, as they go
;; on.  gossip-status.el has a line for each, and a buffer here shows one.
;;
;;; Code:

(require 'gossip-ui)
(require 'gossip-rich)

(declare-function gossip-status--open-p "gossip-status")
(declare-function gossip-status--draw "gossip-status")

(defconst gossip-sessions--most 400 "So many rows of a session are kept, as the daemon does.")
(defconst gossip-sessions--few 10 "So many lines of what went into a tool, or came out, are shown.")

(defvar gossip-sessions--all nil
  "The sessions as the daemon lists them, by name.
Each also has `:rows', what was said and done in it with the newest first,
`:writing', the reply as far as it is written, `:seen', whether these are
here, and `:asked', whether we are told what is new.")
(defvar gossip-sessions--listed nil "Whether the daemon listed them.")
(defvar gossip-sessions--buffers (make-hash-table :test #'equal) "Buffers that show a session, by its id.")
(defvar gossip-sessions--timer nil "What will draw them again, if something changed.")

(defvar-local gossip-sessions--id nil "Which session this buffer shows.")
(defvar-local gossip-sessions--open nil "Keys of the first of those tool calls that are shown in full.")
(defvar-local gossip-sessions--above nil "What is drawn above the reply that is being written.")
(defvar-local gossip-sessions--end-start nil "Where that reply starts.")
(defvar-local gossip-sessions--stale nil "Whether something changed while this buffer wasn't on screen.")

;;; What there is

(defun gossip-sessions--with (id)
  "The session with ID."
  (seq-find (lambda (s) (equal (plist-get s :id) id)) gossip-sessions--all))

(defun gossip-sessions--ended-p (s)
  "Whether S is only here to be read."
  (equal (plist-get s :state) "ended"))

(defun gossip-sessions--did (tool text)
  "What TOOL is used for, by TEXT, in a line."
  (let ((text (gossip-ui--line text)) (tool (gossip-ui--line tool)))
    (cond ((string-empty-p tool) text)
          ((string-empty-p text) tool)
          (t (concat tool ": " text)))))

(defun gossip-sessions--asks (s)
  "What S wants to do and waits with, in a line; or nil."
  (when-let* ((ask (plist-get s :ask)))
    (gossip-sessions--did (or (plist-get ask :tool) "") (or (plist-get ask :text) ""))))

(defun gossip-sessions--buffer (id)
  "The buffer that shows the session with ID, if there is one."
  (let ((buffer (gethash id gossip-sessions--buffers)))
    (and (buffer-live-p buffer) buffer)))

(defun gossip-sessions--forget ()
  "The daemon has to be asked again for all it knows."
  (setq gossip-sessions--listed nil)
  (dolist (s gossip-sessions--all) (plist-put s :asked nil)))

(defun gossip-sessions--fetch ()
  "Ask which sessions there are.  An older daemon doesn't know of any."
  (gossip-ui--ask 'session/list nil #'gossip-sessions--set (lambda (_) (gossip-sessions--set nil))))

(defun gossip-sessions--set (sessions)
  "Take SESSIONS as those there are."
  (setq gossip-sessions--listed t)
  (dolist (old gossip-sessions--all)
    (unless (seq-find (lambda (s) (equal (plist-get s :id) (plist-get old :id))) sessions)
      (gossip-sessions--end old)))
  (seq-doseq (s sessions) (gossip-sessions--take s))
  (gossip-sessions--draw-soon)
  (gossip-status--draw))

(defun gossip-sessions--take (new)
  "Take NEW as what is known of a session now."
  (let* ((id (plist-get new :id)) (old (gossip-sessions--with id)))
    (setq gossip-sessions--all
          (seq-sort-by (lambda (s) (concat (downcase (gossip-ui--line (plist-get s :name))) "\0" (plist-get s :id))) #'string<
                       (cons (append new (cl-loop for key in '(:rows :writing :seen :asked) append (list key (plist-get old key))))
                             (remq old gossip-sessions--all))))))

(defun gossip-sessions--end (s)
  "S is over."
  (plist-put s :state "ended")
  (dolist (key '(:ask :agent :asked)) (plist-put s key nil)))

(defun gossip-sessions--stopped ()
  "The daemon is gone.  Without it there is no telling what they do."
  (mapc #'gossip-sessions--end gossip-sessions--all)
  (setq gossip-sessions--listed nil)
  (gossip-sessions--draw-soon))

(defun gossip-sessions--add (s new)
  "Take in what is NEW in S."
  (when (gossip-ui--true (plist-get new :fresh))
    (plist-put s :rows nil))
  (when (or (gossip-ui--true (plist-get new :fresh)) (gossip-ui--true (plist-get new :written)))
    (plist-put s :writing nil))
  ;; A new list only if something in it is new: see `gossip-sessions--draw'.
  (unless (seq-empty-p (plist-get new :rows))
    (let ((rows (copy-sequence (plist-get s :rows))))
      (seq-doseq (row (plist-get new :rows))
        (if-let* ((old (seq-position rows row (lambda (a b) (equal (plist-get a :key) (plist-get b :key))))))
            (setf (nth old rows) row)
          (push row rows)))
      (plist-put s :rows (seq-take rows gossip-sessions--most))))
  (plist-put s :writing (concat (plist-get s :writing) (plist-get new :writing) (plist-get new :write))))

(defun gossip-sessions--follow ()
  "Be told what goes on in the sessions that are open, and in no others."
  (setq gossip-sessions--all
        (seq-remove (lambda (s) (and (gossip-sessions--ended-p s) (not (gossip-sessions--buffer (plist-get s :id)))))
                    gossip-sessions--all))
  (when (and gossip-sessions--listed (gossip--live-p))
    (dolist (s gossip-sessions--all)
      (let* ((id (plist-get s :id))
             (wanted (and (or (gossip-sessions--buffer id) (gossip-status--open-p (concat "c:" id))) t)))
        (unless (or (gossip-sessions--ended-p s) (eq wanted (plist-get s :asked)))
          (plist-put s :asked wanted)
          (unless wanted
            (dolist (key '(:rows :writing :seen)) (plist-put s key nil)))
          (gossip-ui--ask 'session/watch (list :id id :on (or wanted :json-false))
                          (lambda (all)
                            (when-let* ((s (and wanted (gossip-sessions--with id))) ((plist-get s :asked)))
                              (plist-put s :seen t)
                              (gossip-sessions--add s (append '(:fresh t) all))
                              (gossip-sessions--draw-soon)
                              (gossip-status--draw)))
                          ;; It ended just now, and we are told so.
                          #'ignore))))))

(defun gossip-sessions--hear (method params)
  "Take note of the notification METHOD with PARAMS."
  (let ((s (gossip-sessions--with (plist-get params :id))))
    (when (pcase method
            ('session/changed (gossip-sessions--take params) t)
            ('session/gone (when s (gossip-sessions--end s)) t)
            ;; Without the rest, what is new says little: that is on its way.
            ('session/rows (when (plist-get s :seen) (gossip-sessions--add s params)) t))
      (gossip-sessions--draw-soon)))
  nil)

;; Before the page is drawn, which shows some of it.
(add-hook 'gossip-notification-functions #'gossip-sessions--hear -50)

;;; A session in view

(defvar gossip-session-mode-map
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map special-mode-map)
    (define-key map (kbd "TAB") #'gossip-session-toggle)
    (define-key map (kbd "RET") #'gossip-session-toggle)
    (define-key map (kbd "<backtab>") #'gossip-session-toggle-all)
    (define-key map (kbd "g") #'gossip-session-refresh)
    (define-key map (kbd "C-c C-w") #'gossip-copy-code)
    (define-key map (kbd "C-c C-j") #'gossip-chat)
    (define-key map (kbd "C-c C-l") #'gossip)
    map)
  "Keymap for `gossip-session-mode'.")

(define-derived-mode gossip-session-mode special-mode "Gossip-Session"
  "A session of Claude Code, as it goes on.
\\<gossip-session-mode-map>\\[gossip-session-toggle] shows what its tools were given and gave back.
\\{gossip-session-mode-map}"
  (setq-local word-wrap t)
  (setq-local truncate-lines nil)
  (setq-local fringe-indicator-alist '((continuation nil nil)))
  (setq header-line-format '((:eval (gossip-sessions--header))))
  (buffer-disable-undo)
  (add-hook 'window-buffer-change-functions #'gossip-sessions--shown nil t)
  (add-hook 'kill-buffer-hook #'gossip-sessions--closed nil t))

(defun gossip-sessions--open-it (id)
  "Show the session with ID."
  (let* ((s (or (gossip-sessions--with id) (user-error "That session is over")))
         (buffer (or (gossip-sessions--buffer id)
                     (generate-new-buffer (format "*gossip session: %s*" (gossip-ui--line (plist-get s :name)))))))
    (puthash id buffer gossip-sessions--buffers)
    (with-current-buffer buffer
      (unless (derived-mode-p 'gossip-session-mode)
        (gossip-session-mode)
        (setq gossip-sessions--id id
              gossip-ui--input (point-min-marker))
        (gossip-sessions--draw)
        (goto-char (point-max))))
    (pop-to-buffer-same-window buffer)
    (gossip-sessions--follow)))

(defun gossip-sessions--closed ()
  "This buffer goes: nobody has to tell us any more what goes on in there."
  (remhash gossip-sessions--id gossip-sessions--buffers)
  (gossip-sessions--follow))

(defun gossip-sessions--shown (_)
  "This buffer is on screen now."
  (when gossip-sessions--stale (gossip-sessions--draw)))

(defun gossip-sessions--draw-soon ()
  "Draw the sessions again in a moment, once for all that happens until then."
  (unless gossip-sessions--timer
    (setq gossip-sessions--timer (run-with-timer 0.1 nil #'gossip-sessions--draw-all))))

(defun gossip-sessions--draw-all ()
  "Draw the sessions that are on screen; others once they are."
  (when gossip-sessions--timer
    (cancel-timer gossip-sessions--timer)
    (setq gossip-sessions--timer nil))
  (maphash (lambda (_ buffer)
             (when (buffer-live-p buffer)
               (with-current-buffer buffer
                 (if (get-buffer-window buffer t) (gossip-sessions--draw)
                   (setq gossip-sessions--stale t)))))
           gossip-sessions--buffers))

(defun gossip-sessions--header ()
  "Which session this is, and what it does."
  (if-let* ((s (gossip-sessions--with gossip-sessions--id)))
      (string-replace "%" "%%"
                      (concat " " (propertize (gossip-ui--line (plist-get s :name)) 'face 'gossip-title-face) "  "
                              (propertize (plist-get s :state) 'face (if (plist-get s :ask) 'gossip-accent-face 'gossip-dim-face)) "  "
                              (gossip-ui--dim (abbreviate-file-name (gossip-ui--line (plist-get s :folder))))))
    ""))

(defun gossip-sessions--draw ()
  "Draw this session again.
While a reply is written, only that: what is above it can be long."
  (setq gossip-sessions--stale nil)
  (when-let* ((s (gossip-sessions--with gossip-sessions--id)))
    (let ((above (list (plist-get s :name) (plist-get s :seen) gossip-sessions--open)) (rows (plist-get s :rows)))
      (if (and rows (eq rows (car gossip-sessions--above)) (equal above (cdr gossip-sessions--above)))
          (gossip-ui--redraw (lambda () (gossip-sessions--insert-end s)) gossip-sessions--end-start)
        (setq gossip-sessions--above nil)
        (gossip-ui--redraw (lambda ()
                             (gossip-sessions--insert s)
                             (setq gossip-sessions--above (cons rows above))))))
    (force-mode-line-update)))

(defun gossip-sessions--insert (s)
  "Insert what was said and done in S."
  (let ((rows (reverse (plist-get s :rows))) (writing (or (plist-get s :writing) "")) before)
    (cond ((not (plist-get s :seen)) (insert (gossip-ui--dim "Loading…") "\n"))
          ((and (null rows) (string-empty-p writing)) (insert (gossip-ui--dim "Nothing was said here yet.") "\n")))
    (while rows
      (let* ((row (car rows)) (who (plist-get row :who)) (by (if (equal who "tool") "claude" who)) (start (point)))
        (unless (or (equal by before) (equal who "note"))
          (gossip-sessions--heading s by (gossip-ui--ts row)))
        (setq before by)
        (if (equal who "tool")
            ;; What it did in between is one line.
            (let ((tools (seq-take-while (lambda (r) (equal (plist-get r :who) "tool")) rows)))
              (gossip-sessions--tools tools)
              (setq rows (nthcdr (length tools) rows)))
          (pcase who
            ("note" (insert "\n" (gossip-ui--dim (format "── %s%s ──" (if (> (gossip-ui--ts row) 0) (format-time-string "%H:%M  " (gossip-ui--ts row)) "")
                                                         (gossip-ui--line (plist-get row :text)))) "\n"))
            ("you" (gossip-sessions--body (gossip-ui--text (plist-get row :text))))
            (_ (gossip-sessions--body (gossip-sessions--rich row))))
          (setq rows (cdr rows)))
        (put-text-property start (point) 'gossip-id (plist-get row :key))))
    (setq gossip-sessions--end-start (point))
    (gossip-sessions--insert-end s)))

(defun gossip-sessions--insert-end (s)
  "Insert what is being written in S, and what it asks."
  (let ((writing (or (plist-get s :writing) "")))
    (unless (string-empty-p writing)
      (unless (member (plist-get (car (plist-get s :rows)) :who) '("claude" "tool"))
        (gossip-sessions--heading s "claude" (float-time)))
      (gossip-sessions--body (gossip-rich (gossip-ui--text writing))))
    (when-let* ((asks (gossip-sessions--asks s)))
      (insert "\n" (propertize (format "%s asks: %s" (gossip-ui--line (plist-get s :name)) asks) 'face 'gossip-accent-face) "\n")
      (gossip-sessions--quote (plist-get (plist-get s :ask) :input) nil)
      (insert (gossip-ui--dim "Answer it in the terminal it runs in.") "\n"))
    (set-marker gossip-ui--input (point))))

(defun gossip-sessions--heading (s who ts)
  "Insert who speaks in S from here on: WHO, since TS."
  (insert "\n"
          (if (equal who "you") (propertize "you" 'face 'gossip-self-face)
            (propertize (gossip-ui--line (plist-get s :name)) 'face 'gossip-peer-face))
          (if (> ts 0) (concat "  " (gossip-ui--dim (format-time-string "%H:%M" ts))) "")
          "\n"))

(defun gossip-sessions--body (text)
  "Insert TEXT that somebody wrote."
  (let ((start (point)))
    (insert text "\n")
    (gossip-ui--put-missing start (point) 'line-prefix "  ")
    (gossip-ui--put-missing start (point) 'wrap-prefix "  ")))

(defun gossip-sessions--rich (row)
  "What ROW says, formatted the first time it is shown."
  (or (plist-get row :rich)
      (let ((text (gossip-rich (gossip-ui--text (plist-get row :text)))))
        (plist-put row :rich text)
        text)))

(defun gossip-sessions--tools (rows)
  "Insert ROWS, tools that were used one after the other."
  (let* ((key (plist-get (car rows) :key)) (open (member key gossip-sessions--open)) (start (point)) (n (length rows))
         (failed (seq-count (lambda (r) (gossip-ui--true (plist-get r :failed))) rows))
         (did (lambda (r) (gossip-sessions--did (or (plist-get r :tool) "") (or (plist-get r :text) "")))))
    (insert (gossip-ui--dim (concat (if open "▾ " "▸ ")
                                    (if (= n 1) (funcall did (car rows)) (format "%d tool calls" n))
                                    (cond ((zerop failed) "") ((= n 1) ", failed") (t (format ", %d failed" failed)))))
            "\n")
    (when open
      (dolist (r rows)
        (when (> n 1)
          (insert "  " (propertize (funcall did r) 'face (if (gossip-ui--true (plist-get r :failed)) 'gossip-warn-face 'default)) "\n"))
        (gossip-sessions--quote (plist-get r :input) nil)
        (gossip-sessions--quote (plist-get r :result) 'gossip-dim-face)))
    (put-text-property start (point) 'gossip-tools key)
    (gossip-ui--put-missing start (point) 'line-prefix "  ")
    (gossip-ui--put-missing start (point) 'wrap-prefix "      ")))

(defun gossip-sessions--quote (text face)
  "Insert the beginning of TEXT, in FACE: what went into a tool, or came out."
  (let* ((lines (split-string (gossip-ui--text (or text "")) "\n")) (left (- (length lines) gossip-sessions--few)))
    (unless (equal lines '(""))
      (insert (propertize (concat (mapconcat (lambda (l) (concat "    " l "\n")) (seq-take lines gossip-sessions--few) "")
                                  (cond ((<= left 0) "")
                                        ;; What is cut already has more than we know of.
                                        ((string-suffix-p "…" text) "    and more\n")
                                        (t (format "    and %d more lines\n" left))))
                          'face (or face 'default))))))

(defun gossip-sessions--texts ()
  "What was written in this session, formatted, the newest first."
  (mapcar #'gossip-sessions--rich
          (seq-filter (lambda (r) (equal (plist-get r :who) "claude")) (plist-get (gossip-sessions--with gossip-sessions--id) :rows))))

(defun gossip-session-toggle ()
  "Show what went into the tools at point and came out, or hide it.
Elsewhere, do so for all."
  (interactive nil gossip-session-mode)
  (let ((key (get-text-property (point) 'gossip-tools)))
    (if (null key) (gossip-session-toggle-all)
      (goto-char (car (gossip-ui--region-of key)))
      ;; A heading may be above it.
      (unless (get-text-property (point) 'gossip-tools)
        (goto-char (next-single-property-change (point) 'gossip-tools)))
      (setq gossip-sessions--open (if (member key gossip-sessions--open) (remove key gossip-sessions--open)
                                    (cons key gossip-sessions--open)))
      (gossip-sessions--draw))))

(defun gossip-session-toggle-all ()
  "Show what went into all tools and came out, or hide it."
  (interactive nil gossip-session-mode)
  (setq gossip-sessions--open
        (unless gossip-sessions--open
          (mapcar (lambda (r) (plist-get r :key)) (plist-get (gossip-sessions--with gossip-sessions--id) :rows))))
  (gossip-sessions--draw))

(defun gossip-session-refresh ()
  "Ask for everything again, starting the daemon if it is gone."
  (interactive nil gossip-session-mode)
  (gossip-ensure)
  (gossip-sessions--fetch))

(provide 'gossip-sessions)
;;; gossip-sessions.el ends here
