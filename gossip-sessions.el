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
(require 'gossip-answer)

(declare-function gossip-status--open-p "gossip-status")
(declare-function gossip-status--draw "gossip-status")
(declare-function gossip-status--join "gossip-status")
(defvar gossip-status--name)

(defconst gossip-sessions--most 400 "So many rows of a session are kept, as the daemon does.")
(defconst gossip-sessions--few 10 "So many lines of what went into a tool, or came out, are shown.")
(defvar gossip-sessions--piece 2000 "A reply that is being written is drawn in pieces of about so many letters.")

(defvar gossip-sessions--all nil
  "The sessions as the daemon lists them, by name.
Each also has `:rows', what was said and done in it with the newest first,
`:writing', the reply as far as it is written, `:waiting', what was written
here and has not gone in yet, `:commands' of its own, `:seen', whether these
are here, and `:asked', whether we are told what is new.")
(defvar gossip-sessions--listed nil "Whether the daemon listed them.")
(defvar gossip-sessions--buffers (make-hash-table :test #'equal) "Buffers that show a session, by its id.")
(defvar gossip-sessions--timer nil "What will draw them again, if something changed.")

(defvar-local gossip-sessions--id nil "Which session this buffer shows.")
(defvar-local gossip-sessions--open nil "Keys of the tool calls that are shown in full, or t for all.")
(defvar-local gossip-sessions--drawn nil "What is drawn, as (START . BLOCK) each: see `gossip-sessions--blocks'.")
(defvar-local gossip-sessions--stale nil "Whether something changed while this buffer wasn't on screen.")

;;; What there is

(defun gossip-sessions--with (id)
  "The session with ID."
  (seq-find (lambda (s) (equal (plist-get s :id) id)) gossip-sessions--all))

(defun gossip-sessions--ended-p (s)
  "Whether S is only here to be read."
  (equal (plist-get s :state) "ended"))

(defun gossip-sessions--here-p (s)
  "Whether we are told what goes on in S."
  (not (member (plist-get s :state) '("ended" "not connected"))))

(defun gossip-sessions--did (tool text)
  "What TOOL is used for, by TEXT, in a line."
  (let ((text (gossip-ui--line text)) (tool (gossip-ui--line tool)))
    (cond ((string-empty-p tool) text)
          ((string-empty-p text) tool)
          (t (concat tool ": " text)))))

(defun gossip-sessions--no (s)
  "Why nothing can be written to S, if so."
  (cond ((gossip-sessions--ended-p s) (format "%s ended" (gossip-ui--line (plist-get s :name))))
        ((not (gossip-ui--true (plist-get s :takes)))
         (format "%s runs with an older version of gossip.  Start it again to write to it here" (gossip-ui--line (plist-get s :name))))))

(defun gossip-sessions--tell (s text)
  "Write TEXT to S, as if it were typed there."
  (let ((id (plist-get s :id)) (name (gossip-ui--line (plist-get s :name))))
    (gossip-ui--ask 'session/send (list :id id :text text) #'ignore
                    (lambda (err)
                      (gossip-sessions--give-back id name text)
                      (message "gossip: not sent to %s: %s" name (plist-get err :message))))))

(defun gossip-sessions--give-back (id name text)
  "TEXT didn't get to the session with ID, called NAME, which may be gone by now.
It is where one writes to it."
  (unless (gossip-sessions--with id)
    (push (list :id id :name name :folder "" :state "ended" :last "") gossip-sessions--all)
    (gossip-sessions--sort))
  (with-current-buffer (gossip-sessions--buffer-of (gossip-sessions--with id))
    (gossip-ui--give-back text))
  (gossip-status--draw))

(defun gossip-sessions--stop (sessions)
  "Stop what SESSIONS do."
  (let (stop not)
    (dolist (s sessions)
      (let* ((name (gossip-ui--line (plist-get s :name)))
             (no (or (gossip-sessions--no s) (when (equal (plist-get s :state) "idle") (format "%s does nothing now" name)))))
        (if no (push no not) (push s stop))))
    (unless stop (user-error "%s" (string-join (nreverse not) ".  ")))
    (gossip-ensure)
    (setq stop (nreverse stop))
    (let ((said (string-join (cons (format "Told %s to stop" (gossip-status--join (mapcar (lambda (s) (gossip-ui--line (plist-get s :name))) stop) t))
                                   (nreverse not))
                             ".  ")))
      (dolist (s stop)
        (gossip-ui--ask 'session/stop (list :id (plist-get s :id)) (lambda (_) (message "%s" said)))))))

(defun gossip-sessions--asks (s)
  "What S wants to do and waits with, in a line; or nil."
  (when-let* ((ask (plist-get s :ask)))
    (gossip-sessions--did (or (plist-get ask :tool) "") (or (plist-get ask :text) ""))))

(defun gossip-sessions--buffer (id)
  "The buffer that shows the session with ID, if there is one."
  (let ((buffer (gethash id gossip-sessions--buffers)))
    (and (buffer-live-p buffer) buffer)))

(defun gossip-sessions--written-p (s)
  "Whether something for S is written and not sent."
  (when-let* ((buffer (gossip-sessions--buffer (plist-get s :id))))
    (with-current-buffer buffer (not (string-empty-p (gossip-ui--draft))))))

(defun gossip-sessions--forget ()
  "The daemon has to be asked again for all it knows."
  (setq gossip-sessions--listed nil)
  (dolist (s gossip-sessions--all) (plist-put s :asked nil)))

(defun gossip-sessions--fetch ()
  "Ask which sessions there are.  An older daemon doesn't know of any."
  (gossip-ui--ask 'session/list nil #'gossip-sessions--set (lambda (_) (gossip-sessions--set nil)))
  (gossip-ui--ask 'session/approving nil (lambda (v) (gossip-answer--set (gossip-ui--true (plist-get v :on))))
                  (lambda (_) (gossip-answer--set nil))))

(defun gossip-sessions--set (sessions)
  "Take SESSIONS as those there are."
  (setq gossip-sessions--listed t)
  (let ((before (make-hash-table :test #'equal)))
    (dolist (s gossip-sessions--all) (puthash (plist-get s :id) s before))
    (setq gossip-sessions--all
          (mapcar (lambda (new)
                    (let ((id (plist-get new :id)))
                      (prog1 (gossip-sessions--with-rows new (gethash id before)) (remhash id before))))
                  sessions))
    (maphash (lambda (_ s)
               ;; Its helper links again a moment after us: until then it isn't over.
               (if (equal (plist-get s :state) "not connected") (run-with-timer 5 nil #'gossip-sessions--settle)
                 (gossip-sessions--end s))
               (push s gossip-sessions--all))
             before))
  (gossip-answer--still)
  (gossip-sessions--sort)
  (gossip-sessions--draw-soon)
  (gossip-status--draw))

(defun gossip-sessions--settle ()
  "Those not heard of by now are over."
  (when (and gossip-sessions--listed (gossip--live-p))
    (dolist (s gossip-sessions--all)
      (when (equal (plist-get s :state) "not connected") (gossip-sessions--end s)))
    (gossip-sessions--draw-soon)
    (gossip-status--draw)))

(defun gossip-sessions--with-rows (new old)
  "NEW, what is known of a session now, with what is in it from OLD."
  (when-let* ((buffer (gossip-sessions--buffer (plist-get new :id)))
              ((not (equal (plist-get new :name) (plist-get old :name)))))
    (with-current-buffer buffer (rename-buffer (gossip-sessions--buffer-name new) t)))
  (append new
          ;; Since when it asks that.
          (list :ask-at (if (equal (plist-get (plist-get new :ask) :id) (plist-get (plist-get old :ask) :id)) (plist-get old :ask-at) (float-time)))
          (cl-loop for key in '(:rows :writing :waiting :commands :seen :asked) append (list key (plist-get old key)))))

(defun gossip-sessions--sort ()
  "Put the sessions in the order of their names."
  (setq gossip-sessions--all
        (mapcar #'cdr (sort (mapcar (lambda (s) (cons (concat (downcase (gossip-ui--line (plist-get s :name))) "\0" (plist-get s :id)) s))
                                    gossip-sessions--all)
                            (lambda (a b) (string< (car a) (car b)))))))

(defun gossip-sessions--take (new)
  "Take NEW as what is known of a session now."
  (let* ((old (gossip-sessions--with (plist-get new :id))) (all (gossip-sessions--with-rows new old)))
    (if (and old (equal (plist-get old :name) (plist-get new :name)))
        (setcar (memq old gossip-sessions--all) all)
      (setq gossip-sessions--all (cons all (remq old gossip-sessions--all)))
      (gossip-sessions--sort))))

(defun gossip-sessions--buffer-name (s)
  "What the buffer that shows S is called."
  (format "*gossip session: %s*" (gossip-ui--line (plist-get s :name))))

(defun gossip-sessions--end (s &optional state)
  "S is over, or in STATE."
  (plist-put s :state (or state "ended"))
  (dolist (key '(:ask :agent :asked)) (plist-put s key nil)))

(defun gossip-sessions--stopped ()
  "The daemon is gone.  Without it there is no telling what they do."
  (dolist (s gossip-sessions--all)
    (when (gossip-sessions--here-p s) (gossip-sessions--end s "not connected")))
  (setq gossip-sessions--listed nil)
  (gossip-answer--still)
  (gossip-sessions--draw-soon))

(defun gossip-sessions--add (s new)
  "Take in what is NEW in S."
  (when (gossip-ui--true (plist-get new :fresh))
    (plist-put s :rows nil)
    (plist-put s :waiting nil))
  (dolist (key '(:waiting :commands))
    (when (plist-member new key) (plist-put s key (append (plist-get new key) nil))))
  (when (or (gossip-ui--true (plist-get new :fresh)) (gossip-ui--true (plist-get new :written)))
    (plist-put s :writing nil))
  (unless (seq-empty-p (plist-get new :rows))
    (let ((rows (plist-get s :rows)))
      (seq-doseq (row (plist-get new :rows))
        (if-let* ((old (seq-position rows row (lambda (a b) (equal (plist-get a :key) (plist-get b :key))))))
            (setf (nth old rows) row)
          (push row rows)))
      ;; Without the first, all has to be drawn again: not for each that comes.
      (when (or (gossip-ui--true (plist-get new :fresh)) (> (length rows) (+ gossip-sessions--most 100)))
        (setq rows (seq-take rows gossip-sessions--most)))
      (plist-put s :rows rows)))
  (plist-put s :writing (concat (plist-get s :writing) (plist-get new :writing) (plist-get new :write))))

(defun gossip-sessions--on-page-p (id)
  "Whether the session with ID is open on the page, whatever buffer is current."
  (when-let* ((page (get-buffer gossip-status--name)))
    (with-current-buffer page (gossip-status--open-p (concat "c:" id)))))

(defun gossip-sessions--follow ()
  "Be told what goes on in the sessions that are open, and in no others."
  (setq gossip-sessions--all
        (seq-remove (lambda (s) (not (or (gossip-sessions--here-p s) (gossip-sessions--buffer (plist-get s :id)))))
                    gossip-sessions--all))
  (when (and gossip-sessions--listed (gossip--live-p))
    (dolist (s gossip-sessions--all)
      (let* ((id (plist-get s :id))
             (wanted (and (or (gossip-sessions--buffer id) (gossip-sessions--on-page-p id)) t)))
        (unless (or (not (gossip-sessions--here-p s)) (eq wanted (plist-get s :asked)))
          (plist-put s :asked wanted)
          (unless wanted
            (dolist (key '(:rows :writing :waiting :commands :seen)) (plist-put s key nil)))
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
            ('session/lost
             (let ((name (gossip-ui--line (plist-get params :name))))
               (gossip-sessions--give-back (plist-get params :id) name (plist-get params :text))
               (message "gossip: %s ended before it got what you wrote.  It is kept there" name))
             t)
            ;; Without the rest, what is new says little: that is on its way.
            ('session/rows (when (plist-get s :seen) (gossip-sessions--add s params)) t)
            ('session/approving (gossip-answer--set (gossip-ui--true (plist-get params :on))) t))
      (gossip-answer--still)
      (gossip-sessions--draw-soon)))
  nil)

;; Before the page is drawn, which shows some of it.
(add-hook 'gossip-notification-functions #'gossip-sessions--hear -50)

;;; A session in view

(defvar gossip-session-mode-map
  (let ((map (make-sparse-keymap)))
    (define-key map (kbd "RET") #'gossip-session-send)
    (define-key map (kbd "C-j") #'newline)
    (define-key map (kbd "M-RET") #'newline)
    (define-key map (kbd "S-<return>") #'newline)
    (define-key map (kbd "TAB") #'gossip-session-toggle)
    (define-key map (kbd "<backtab>") #'gossip-session-toggle-all)
    (define-key map (kbd "C-c C-k") #'gossip-session-stop)
    (define-key map (kbd "C-c C-a") #'gossip-session-answer)
    (define-key map (kbd "C-c C-d") #'gossip-session-refuse)
    (define-key map (kbd "C-c C-r") #'gossip-session-refresh)
    (define-key map (kbd "C-c C-w") #'gossip-copy-code)
    (define-key map (kbd "C-c C-j") #'gossip-chat)
    (define-key map (kbd "C-c C-l") #'gossip)
    map)
  "Keymap for `gossip-session-mode'.")

(define-derived-mode gossip-session-mode nil "Gossip-Session"
  "A session of Claude Code, as it goes on.
Write at the bottom: \\<gossip-session-mode-map>\\[gossip-session-send] sends it as if it were typed there.
What begins with a slash is a command of Claude Code.  \\[gossip-session-stop] stops what it does.
\\[gossip-session-answer] answers what it asks, and \\[gossip-session-refuse] refuses it.
\\[gossip-session-toggle] shows what its tools were given and gave back.
\\{gossip-session-mode-map}"
  (setq-local word-wrap t)
  (setq-local truncate-lines nil)
  (setq-local truncate-partial-width-windows nil)
  (setq-local fringe-indicator-alist '((continuation nil nil)))
  (setq header-line-format '((:eval (gossip-sessions--header))))
  (setq-local filter-buffer-substring-function #'gossip-ui--copied-text)
  (setq-local gossip-ui--instead #'gossip-sessions--instead)
  (add-hook 'after-change-functions #'gossip-ui--show-hint nil t)
  (add-hook 'pre-command-hook #'gossip-sessions--before-command nil t)
  (add-hook 'completion-at-point-functions #'gossip-sessions--commands nil t)
  (add-hook 'window-buffer-change-functions #'gossip-sessions--shown nil t)
  (add-hook 'kill-buffer-hook #'gossip-sessions--closed nil t))

(defun gossip-sessions--open-it (id)
  "Show the session with ID."
  (let ((buffer (gossip-sessions--buffer-of (or (gossip-sessions--with id) (user-error "That session is over")))))
    (pop-to-buffer-same-window buffer)
    (gossip-sessions--follow)))

(defun gossip-sessions--buffer-of (s)
  "The buffer that shows S, made if there is none."
  (let* ((id (plist-get s :id))
         (buffer (or (gossip-sessions--buffer id)
                     (generate-new-buffer (gossip-sessions--buffer-name s)))))
    (puthash id buffer gossip-sessions--buffers)
    (with-current-buffer buffer
      (unless (derived-mode-p 'gossip-session-mode)
        (gossip-session-mode)
        (setq gossip-sessions--id id
              gossip-ui--input (point-min-marker)
              gossip-ui--hint (make-overlay (point-max) (point-max) nil t t))
        (gossip-sessions--draw)
        (goto-char (point-max))))
    buffer))

(defun gossip-sessions--closed ()
  "This buffer goes: nobody has to tell us any more what goes on in there."
  (remhash gossip-sessions--id gossip-sessions--buffers)
  (gossip-sessions--follow))

(defun gossip-sessions--shown (window)
  "What is in WINDOW is on screen now."
  ;; Before Emacs 29 another buffer may be current.
  (with-current-buffer (window-buffer window)
    (when gossip-sessions--stale (gossip-sessions--draw))))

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

;; A session is drawn in blocks.  Those at the end change all the time, while
;; those above can be long and stay as they are.

(defun gossip-sessions--draw ()
  "Draw this session again, from the first block on that is another now."
  (setq gossip-sessions--stale nil)
  (when-let* ((s (gossip-sessions--with gossip-sessions--id)))
    ;; For the hint.
    (setq gossip--chat-peer-name (unless (gossip-sessions--no s) (plist-get s :name)))
    (let ((new (gossip-sessions--blocks s)) (old gossip-sessions--drawn) kept)
      (while (and old new (equal (cdar old) (car new)))
        (push (pop old) kept)
        (pop new))
      (when (or old new)
        (gossip-ui--redraw (lambda ()
                             (dolist (block new)
                               (push (cons (point) block) kept)
                               (gossip-sessions--insert-block block)
                               (add-text-properties (caar kept) (point) '(read-only t front-sticky (read-only) rear-nonsticky t field gossip)))
                             (set-marker gossip-ui--input (point))
                             (setq gossip-sessions--drawn (nreverse kept)))
                           (cond (old (caar old)) (kept (marker-position gossip-ui--input)) (t (point-min))))))
    (gossip-ui--show-hint)
    (force-mode-line-update)))

(defun gossip-sessions--blocks (s)
  "What there is to see of S, from the first to the last.
Each is (ID HEAD KIND . WHAT).  Two that are `equal' look the same."
  (let ((rows (reverse (plist-get s :rows))) (writing (gossip-ui--text (plist-get s :writing))) (asks (gossip-sessions--asks s)) by blocks)
    (cond ((not (plist-get s :seen))
           (push (list nil nil 'say (if (gossip-sessions--ended-p s) "It ended before anything was here." "Loading…")) blocks))
          ((and (null rows) (string-empty-p writing) (null asks)) (push '(nil nil say "Nothing was said here yet.") blocks)))
    (while rows
      (let* ((row (pop rows)) (who (plist-get row :who)) (key (plist-get row :key)) (speaks (if (equal who "tool") "claude" who))
             (head (unless (or (equal speaks by) (equal who "note")) (gossip-sessions--heading s speaks (gossip-ui--ts row)))))
        (setq by speaks)
        (push (append (list key head)
                      (pcase who
                        ;; What it did in between is one line.
                        ("tool" (let ((tools (cons row (seq-take-while (lambda (r) (equal (plist-get r :who) "tool")) rows))))
                                  (setq rows (nthcdr (1- (length tools)) rows))
                                  (let* ((keys (mapcar (lambda (r) (plist-get r :key)) tools)) (open (gossip-sessions--open-p keys)))
                                    (list 'tools keys (gossip-sessions--used tools) (when open tools)))))
                        ("note" (list 'note (gossip-ui--ts row) (gossip-ui--line (plist-get row :text))))
                        ("you" (list 'body (plist-get row :text)))
                        (_ (list 'rich row))))
              blocks)))
    (unless (string-empty-p writing)
      (let ((head (unless (equal by "claude") (gossip-sessions--heading s "claude" (float-time)))) (pieces (gossip-sessions--pieces writing)))
        (while pieces
          (push (list 'writing head 'piece (pop pieces) (null pieces)) blocks)
          (setq head nil))))
    (when asks
      (push (list 'ask nil 'ask (format "%s asks: %s" (gossip-ui--line (plist-get s :name)) asks)
                  (plist-get (plist-get s :ask) :input) (and (plist-get (plist-get s :ask) :id) t))
            blocks))
    (when-let* ((waiting (plist-get s :waiting)))
      ;; Those behind it, if it ended first.
      (push (list 'waiting (gossip-sessions--heading s "you" 0 (if (gossip-sessions--ended-p s) "not sent" "waiting")) 'waiting waiting) blocks))
    (when (gossip-sessions--writes-p s) (push '(nil nil input) blocks))
    (nreverse blocks)))

(defun gossip-sessions--pieces (text)
  "TEXT, a reply that is being written, in pieces that look as they do in it.
Only the last one changes when more is written, so blocks of code are whole."
  (let ((from 0) (look 0) (size (length text)) (code t) end pieces)
    (while (and (< (+ from gossip-sessions--piece) size)
                (setq end (string-search "\n" text (+ from gossip-sessions--piece))))
      (setq end (1+ end))
      (while (and code (< look end))
        (if (not (and (string-match "^[ \t]*```[^`\n]*$" text look) (< (match-beginning 0) end)))
            (setq look end)
          (let ((inside (min size (1+ (match-end 0)))))
            (if (string-match "^[ \t]*```+[ \t]*$" text inside)
                (setq look (min size (1+ (match-end 0))) end (max end look))
              ;; It has no end yet: until then, these are lines like others.
              (setq code nil)))))
      (push (substring text from end) pieces)
      (setq from end))
    (nreverse (cons (substring text from) pieces))))

(defun gossip-sessions--insert-block (block)
  "Insert BLOCK, as `gossip-sessions--blocks' made it."
  (pcase-let ((`(,id ,head ,kind . ,what) block) (start (point)))
    (when head
      (insert head)
      (put-text-property start (point) 'gossip-id (cons 'name id))
      (setq start (point)))
    (pcase kind
      ('say (insert (gossip-ui--dim (car what)) "\n"))
      ('note (insert "\n" (gossip-ui--dim (format "── %s%s ──" (if (> (car what) 0) (format-time-string "%H:%M  " (car what)) "") (cadr what))) "\n"))
      ('body (gossip-sessions--body (concat (gossip-ui--text (car what)) "\n")))
      ('rich (gossip-sessions--body (concat (gossip-sessions--rich (car what)) "\n")))
      ('piece (gossip-sessions--body (concat (gossip-rich (car what)) (when (cadr what) "\n"))))
      ('tools (apply #'gossip-sessions--tools what))
      ('ask (insert "\n" (propertize (car what) 'face 'gossip-accent-face) "\n")
            (gossip-sessions--quote (cadr what) nil)
            (insert (gossip-ui--dim (if (nth 2 what) "C-c C-a answers it, C-c C-d refuses." "Answer it in the terminal it runs in.")) "\n"))
      ('waiting (gossip-sessions--body (gossip-ui--dim (mapconcat (lambda (w) (concat (gossip-ui--text w) "\n")) (car what) ""))))
      ('input (insert (propertize "\n" 'face 'gossip-rule-face) (propertize "› " 'face 'gossip-accent-face))))
    (when id
      (gossip-ui--put-missing start (point) 'gossip-id id))))

(defun gossip-sessions--instead (id)
  "What is drawn now in place of what had ID."
  (pcase id
    (`(name . ,id) id)
    ;; All of it is there now.
    ('writing (plist-get (seq-find (lambda (r) (equal (plist-get r :who) "claude")) (plist-get (gossip-sessions--with gossip-sessions--id) :rows)) :key))
    ;; One of several tools that are a line together.
    ((pred stringp) (cl-loop for (_ key _ kind keys) in gossip-sessions--drawn
                             when (and (eq kind 'tools) (member id keys)) return key))))

(defun gossip-sessions--heading (s who ts &optional how)
  "Who speaks in S from here on: WHO, since TS, or HOW."
  (concat "\n"
          (if (equal who "you") (propertize "you" 'face 'gossip-self-face)
            (propertize (gossip-ui--line (plist-get s :name)) 'face 'gossip-peer-face))
          (if (or how (> ts 0)) (concat "  " (gossip-ui--dim (or how (format-time-string "%H:%M" ts)))) "")
          "\n"))

(defun gossip-sessions--body (text)
  "Insert TEXT that somebody wrote."
  (let ((start (point)))
    (insert text)
    (gossip-ui--put-missing start (point) 'line-prefix "  ")
    (gossip-ui--put-missing start (point) 'wrap-prefix "  ")))

(defun gossip-sessions--rich (row)
  "What ROW says, formatted the first time it is shown."
  (or (plist-get row :rich)
      (let ((text (gossip-rich (gossip-ui--text (plist-get row :text)))))
        (plist-put row :rich text)
        text)))

(defun gossip-sessions--used (rows)
  "What was done in ROWS, tools that were used one after the other, in a line."
  (let ((n (length rows)) (failed (seq-count (lambda (r) (gossip-ui--true (plist-get r :failed))) rows)))
    (concat (if (= n 1) (gossip-sessions--call (car rows)) (format "%d tool calls" n))
            (cond ((zerop failed) "") ((= n 1) ", failed") (t (format ", %d failed" failed))))))

(defun gossip-sessions--call (row)
  "What was done in ROW, in a line."
  (gossip-sessions--did (or (plist-get row :tool) "") (or (plist-get row :text) "")))

(defun gossip-sessions--tools (keys used rows)
  "Insert the line USED about the tool calls with KEYS, and ROWS if they are open."
  (let ((start (point)))
    (insert (gossip-ui--dim (concat (if rows "▾ " "▸ ") used)) "\n")
    (dolist (r rows)
      (let ((from (if (eq r (car rows)) start (point))))
        (when (cdr rows)
          (insert "  " (propertize (gossip-sessions--call r) 'face (if (gossip-ui--true (plist-get r :failed)) 'gossip-warn-face 'default)) "\n"))
        (gossip-sessions--quote (plist-get r :input) nil)
        (gossip-sessions--quote (plist-get r :result) 'gossip-dim-face)
        (put-text-property from (point) 'gossip-id (plist-get r :key))))
    (put-text-property start (point) 'gossip-tools keys)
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

(defun gossip-sessions--writes-p (s)
  "Whether one can write in this buffer, which shows S.
What is written already stays there, whatever becomes of the session."
  (or (not (gossip-sessions--no s)) (not (string-empty-p (gossip-ui--draft)))))

(defun gossip-sessions--before-command ()
  "Typing anywhere in a session writes on its last line, if it has one."
  (gossip-ui--move-undo 0)
  (when (memq this-command gossip-ui--writers)
    (if (gossip-sessions--writes-p (gossip-sessions--with gossip-sessions--id)) (gossip-ui--write-at-the-end)
      (setq this-command #'gossip-sessions--say-no))))

(defun gossip-sessions--say-no ()
  "Say why nothing can be written here."
  (interactive nil gossip-session-mode)
  (user-error "%s" (gossip-sessions--no (gossip-sessions--with gossip-sessions--id))))

(defun gossip-session-send ()
  "Send what is written, or show what went into the tools at point."
  (interactive nil gossip-session-mode)
  (let* ((text (string-trim-right (gossip-ui--draft))) (s (gossip-sessions--with gossip-sessions--id)) (no (gossip-sessions--no s)))
    (cond
     ((get-text-property (point) 'gossip-tools) (gossip-session-toggle))
     ((button-at (point)) (push-button))
     (no (user-error "%s" no))
     ((< (point) gossip-ui--input) (goto-char (point-max)))
     ((string-blank-p text) (message "Nothing written yet"))
     (t
      (gossip-ensure)
      (delete-region gossip-ui--input (point-max))
      (setq gossip-ui--back "")
      (gossip-sessions--tell s text)))))

(defun gossip-session-stop ()
  "Stop what this session does."
  (interactive nil gossip-session-mode)
  (gossip-sessions--stop (list (gossip-sessions--with gossip-sessions--id))))

(defun gossip-session-answer ()
  "Answer what this session asks."
  (interactive nil gossip-session-mode)
  (gossip-sessions--asking #'gossip-answer))

(defun gossip-session-refuse ()
  "Refuse what this session asks."
  (interactive nil gossip-session-mode)
  (gossip-sessions--asking #'gossip-answer-refuse))

(defun gossip-sessions--asking (does)
  "Call DOES with this session, if it asks something."
  (let ((s (gossip-sessions--with gossip-sessions--id)))
    (when (equal (plist-get s :state) "not connected") (user-error "gossip is not connected now"))
    (unless (plist-get s :ask) (user-error "%s asks nothing now" (gossip-ui--line (plist-get s :name))))
    (funcall does (list gossip-sessions--id))))

(defun gossip-sessions--commands ()
  "Complete a command of Claude Code, where one is being written."
  (when (and (>= (point) gossip-ui--input)
             (string-match-p "\\`/[^ \t\n]*\\'" (buffer-substring-no-properties gossip-ui--input (point))))
    (let ((all (mapcar (lambda (c) (cons (concat "/" (gossip-ui--line (elt c 0))) (gossip-ui--line (elt c 1))))
                       (plist-get (gossip-sessions--with gossip-sessions--id) :commands))))
      (list (marker-position gossip-ui--input) (save-excursion (skip-chars-forward "^ \t\n") (point)) all
            :exclusive 'no
            :annotation-function (lambda (name) (concat "  " (cdr (assoc name all))))))))

(defun gossip-session-toggle ()
  "Show what went into the tools at point and came out, or hide it.
Elsewhere, do so for all; but complete a command that is being written."
  (interactive nil gossip-session-mode)
  (let ((keys (get-text-property (point) 'gossip-tools)))
    (if (null keys) (if (gossip-sessions--commands) (completion-at-point) (gossip-session-toggle-all))
      (goto-char (car (gossip-ui--region-of (car keys))))
      (setq gossip-sessions--open
            (cond ((eq gossip-sessions--open t) (seq-difference (gossip-sessions--keys) keys))
                  ((gossip-sessions--open-p keys) (seq-difference gossip-sessions--open keys))
                  (t (append keys gossip-sessions--open))))
      (gossip-sessions--draw))))

(defun gossip-sessions--open-p (keys)
  "Whether the tool calls with KEYS, which are a line together, are shown in full."
  (or (eq gossip-sessions--open t)
      (and (seq-some (lambda (key) (member key gossip-sessions--open)) keys) t)))

(defun gossip-sessions--keys ()
  "The keys of all that was said and done in this session."
  (mapcar (lambda (r) (plist-get r :key)) (plist-get (gossip-sessions--with gossip-sessions--id) :rows)))

(defun gossip-session-toggle-all ()
  "Show what went into all tools and came out, or hide it."
  (interactive nil gossip-session-mode)
  (setq gossip-sessions--open (not (gossip-sessions--open-p (gossip-sessions--keys))))
  (gossip-sessions--draw))

(defun gossip-session-refresh ()
  "Ask for everything again, starting the daemon if it is gone."
  (interactive nil gossip-session-mode)
  (gossip-ensure)
  (gossip-sessions--forget)
  (gossip-sessions--fetch))

(provide 'gossip-sessions)
;;; gossip-sessions.el ends here
