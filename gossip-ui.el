;;; gossip-ui.el --- Conversations, and what gossip shows alike -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; A conversation has a line at the bottom to write on.  Everything is
;; redrawn from what the daemon last said; nothing here waits for it, as
;; most of this runs inside its notifications.  gossip-status.el, which
;; shows all there is on one page, uses the words and menus from here.
;;
;;; Code:

(require 'gossip)
(require 'gossip-rich)
(require 'button)
(require 'transient)

(defcustom gossip-mode-line-unread t
  "Whether the mode line says how much is new."
  :group 'gossip :type 'boolean)

(declare-function gossip-sessions--stopped "gossip-sessions")
(declare-function gossip-sessions--texts "gossip-sessions")
(declare-function gossip-talks--agent-called "gossip-talks")
(declare-function gossip-talks--aim "gossip-talks")
(declare-function gossip-talks--address "gossip-talks")
(declare-function gossip-talks--fetch "gossip-talks")
(declare-function gossip-talks--both-ours-p "gossip-talks")
(declare-function gossip-talks--overheard "gossip-talks")
(declare-function gossip-talks--started "gossip-talks")
(declare-function gossip-talks--states "gossip-talks")
(declare-function gossip-talks--title "gossip-talks")
(declare-function gossip-talks--trusted "gossip-talks")
(declare-function gossip-talks--which "gossip-talks")
(declare-function gossip-talks--writes-to "gossip-talks")
(declare-function gossip-talks-turn "gossip-talks")
(declare-function gossip-trust "gossip-talks")
(declare-function gossip "gossip-status")
(declare-function gossip-status--draw "gossip-status")
(declare-function gossip-status--started "gossip-status")
(defvar gossip-status--name)

(defface gossip-accent-face
  '((((background dark)) :foreground "#ff583d")
    (t :foreground "#c8331d"))
  "Face for what wants your attention."
  :group 'gossip)

(defface gossip-warn-face '((t :inherit warning))
  "Face for what has not arrived." :group 'gossip)

(defface gossip-dim-face '((t :inherit shadow))
  "Face for times and other details." :group 'gossip)

(defface gossip-title-face '((t :inherit bold))
  "Face for headings." :group 'gossip)

(defface gossip-button-face '((t :inherit link))
  "Face for buttons." :group 'gossip)

(defface gossip-rule-face '((t :inherit shadow :underline t :extend t))
  "Face for the line above the one you write on." :group 'gossip)

(defvar gossip-ui--people nil "Contacts as the daemon lists them, newest first.")
(defvar gossip-ui--listed nil "Whether the daemon listed the contacts.")
(defvar gossip-ui--offers nil "Files waiting for an answer, oldest first.")

(defvar gossip-ui--refresh-timer nil)

(defvar gossip-ui-refresh-functions nil
  "Functions called without arguments when it is time to ask what changed.")

(defvar-local gossip-ui--messages nil "This conversation, oldest first.")
(defvar-local gossip-ui--loaded nil)
(defvar-local gossip-ui--loading 0 "How many histories were asked for and are not here.")
(defvar-local gossip-ui--late nil "What arrived since then, newest first.")
(defvar-local gossip-ui--drawn nil "What was drawn last.")
(defvar-local gossip-ui--instead nil "Says by the id of something that is not drawn any more what to go to.")
(defvar-local gossip-ui--back "" "Unsent messages back at the start of the input.")
(defvar-local gossip-ui--limit 100)
(defvar-local gossip-ui--saved nil "Alist of message key to where that file is.")
(defvar-local gossip-ui--input nil "Marker where the text being written starts.")
(defvar-local gossip-ui--hint nil "Overlay shown while nothing is written.")
(defvar-local gossip-ui--watched nil "Whether the user was looking just now.")
(defvar-local gossip-ui--fresh nil "Key of the first message below the New line.")
(defvar-local gossip-ui--copied 0 "Which piece of code was copied last, from the newest back.")

;;; Words

(defun gossip-ui--text (s)
  "S without control characters and those that reorder what follows.
Letters that only a program can read, such as an agent, are seen to be there."
  (replace-regexp-in-string
   "[\U000e0000-\U000e007f]" "\ufffd"
   (replace-regexp-in-string
    "[\0-\10\13-\37\177\u0080-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]" "" (or s ""))))

(defun gossip-ui--line (s)
  "S as one line: contacts choose their names, and those of files."
  (string-join (split-string (gossip-ui--text s)) " "))

(defun gossip-ui--ts (msg)
  "When MSG was sent.  Its author says so, and may name a day no clock shows."
  (let ((ts (plist-get msg :ts)))
    (if (numberp ts) (max 0 (min ts (float-time))) 0)))

(defun gossip-ui--same-day-p (a b)
  (string= (format-time-string "%F" a) (format-time-string "%F" b)))

(defun gossip-ui--when (ts)
  "TS as 14:06, Fri, 2 Dec or 2 Dec 2025."
  (let ((now (float-time)))
    (cond ((gossip-ui--same-day-p ts now) (format-time-string "%H:%M" ts))
          ((< 0 (- now ts) (* 6 86400)) (format-time-string "%a" ts))
          (t (string-trim (format-time-string
                           (if (string= (format-time-string "%Y" ts) (format-time-string "%Y" now))
                               "%e %b" "%e %b %Y")
                           ts))))))

(defun gossip-ui--day (ts)
  "The day of TS in words."
  (let ((now (float-time)))
    (cond ((gossip-ui--same-day-p ts now) "Today")
          ((gossip-ui--same-day-p ts (- now 86400)) "Yesterday")
          (t (format-time-string "%A %e %B %Y" ts)))))

(defun gossip-ui--size (bytes)
  "BYTES in words, as in the terminal."
  (let ((n (float (or bytes 0))) (units '("B" "kB" "MB" "GB" "TB")))
    (while (and (>= n 1000) (cdr units))
      (setq n (/ n 1000) units (cdr units)))
    (format (if (or (>= n 100) (equal (car units) "B")) "%.0f %s" "%.1f %s") n (car units))))

(defun gossip-ui--said (kind body)
  "What a message of KIND with BODY says, on one line."
  (pcase kind
    ("doc-invite" (format "shared a document: %s"
                          (gossip-ui--line (ignore-errors
                                             (plist-get (json-parse-string body :object-type 'plist) :name)))))
    ((or 'nil "chat") (gossip-ui--line (gossip-rich-plain (or body ""))))
    (_ (gossip-ui--line body))))

(defun gossip-ui--true (v)
  "Whether V is a JSON true."
  (eq v t))

(defun gossip-ui--person (id)
  "The contact with ID."
  (seq-find (lambda (p) (equal (plist-get p :id) id)) gossip-ui--people))

(defun gossip-ui--name (person)
  "What PERSON is called here."
  (gossip-ui--line (plist-get person :name)))

(defun gossip-ui--labelled (person)
  "PERSON with the label the user gave them as `:name', and theirs as `:real'."
  (let ((label (gossip-ui--line (plist-get person :label))))
    (if (string-empty-p label) person
      (append (list :name label :real (plist-get person :name)) person))))

(defun gossip-ui--full-name (person)
  "What PERSON is called here, and by themselves."
  (if-let* ((real (plist-get person :real)))
      (format "%s (%s)" (gossip-ui--name person) (gossip-ui--line real))
    (gossip-ui--name person)))

(defun gossip-ui--called (id name)
  "What whoever has the address ID is called here.
Who is gone has only the NAME that came with what they said."
  (if (equal id gossip--node-id) "You"
    (gossip-ui--line (or (plist-get (gossip-ui--person id) :name) name))))

;;; Who is who.  An agent's address is its account, a slash and its name.

(defun gossip-ui--agent-p (person)
  "Whether PERSON is an agent, ours or somebody else's."
  (equal (plist-get person :kind) "agent"))

(defun gossip-ui--human-p (person)
  "Whether PERSON is a person."
  (not (gossip-ui--agent-p person)))

(defun gossip-ui--own-p (person)
  "Whether PERSON is an agent of ours."
  (gossip-ui--true (plist-get person :mine)))

(defun gossip-ui--account (id)
  "The account that the address ID belongs to."
  (car (split-string (or id "") "/")))

(defun gossip-ui--ours-p (id)
  "Whether the address ID is ours or that of an agent of ours."
  (equal (gossip-ui--account id) gossip--node-id))

(defun gossip-ui--from (msg)
  "The address MSG comes from; the daemon may leave out our own."
  (or (plist-get msg :from) gossip--node-id))

(defun gossip-ui--to (msg)
  "The address MSG goes to."
  (or (plist-get msg :to) gossip--node-id))

(defun gossip-ui--key (msg)
  "What tells MSG from all others; its id is only a number."
  (or (plist-get msg :key) (format "%s:%s" (gossip-ui--from msg) (plist-get msg :id))))

(defun gossip-ui--conversation (one two)
  "The conversation that has what goes between the addresses ONE and TWO.
Two agents of ours are named in order."
  (pcase-let* ((`(,ours ,with) (if (gossip-ui--ours-p one) (list one two) (list two one)))
               (agent (cadr (split-string ours "/"))) (other (cadr (split-string with "/"))))
    (cond ((null agent) with)
          ((equal with gossip--node-id) ours)
          ((and (gossip-ui--ours-p with) (string< other agent)) (concat other "|" ours))
          (t (concat agent "|" with)))))

(defun gossip-ui--page (msg)
  "The conversation that MSG, a file or a transfer belongs to."
  (gossip-ui--conversation (gossip-ui--from msg) (gossip-ui--to msg)))

(defun gossip-ui--state (person)
  "How PERSON is, in a word or two."
  (let ((doing (plist-get person :doing)))
    (cond ((gossip-ui--true (plist-get person :turned-away)) "hasn't added you")
          ((not (gossip-ui--true (plist-get person :online))) "offline")
          ((gossip-ui--human-p person) (if (equal (plist-get person :path) "relay") "online, relay" "online"))
          ((equal (plist-get doing :state) "waiting")
           (let ((with (plist-get doing :with)))
             (cond ((null with) "waits for messages")
                   ((equal with gossip--node-id) "waits for you")
                   (t (format "waits for %s" (gossip-ui--called with "somebody"))))))
          (t (pcase (plist-get person :listening) ('nil "running") (:json-false "not listening") (_ "listening"))))))

(defun gossip-ui--deaf-p (person)
  "Whether PERSON is an agent of ours that runs, and isn't told of new messages."
  (and (gossip-ui--own-p person) (gossip-ui--true (plist-get person :online))
       (eq (plist-get person :listening) :json-false)))

(defun gossip-ui--missed (person)
  "How many messages the agent PERSON has yet to read, or nil."
  (let ((behind (plist-get person :behind)))
    (and (numberp behind) (> behind 0) behind)))

(defun gossip-ui--outdated (from to)
  "Whoever has to update gossip before they can get what FROM sends TO, or nil."
  (let ((person (gossip-ui--person (gossip-ui--account to))))
    (and (gossip-ui--true (plist-get person :outdated))
         (or (string-search "/" from) (string-search "/" to))
         person)))

(defun gossip-ui--fate (msg)
  "What became of MSG, as (WORD WORDS FACE), or nil of what others wrote."
  (let* ((from (gossip-ui--from msg)) (to (gossip-ui--to msg)) (failed (plist-get msg :failed))
         (them (or (gossip-ui--person to) (gossip-ui--person (gossip-ui--account to))))
         ;; An agent of ours says how far it has read; nobody else does.
         (agent (and (gossip-ui--mine-p msg) (gossip-ui--own-p them) (plist-get them :behind) them))
         (read (plist-get agent :read))
         (seen (and read (>= (plist-get read :upto)
                             (string-to-number (string-remove-prefix "m" (format "%s" (plist-get msg :id))))))))
    (cond
     ((member (plist-get msg :kind) '("file-declined" "note")) nil)
     ((gossip-ui--true (plist-get msg :held))
      (list "held back" (format "held back: %s talks only to others in its group" (gossip-ui--called to (or (plist-get msg :to-name) to)))
            'gossip-warn-face))
     ((not (gossip-ui--sent-p msg)) nil)
     ((stringp failed) (list "not sent" (gossip-ui--line failed) 'gossip-warn-face))
     ((and agent (not seen)) '("not read" "not read yet" gossip-dim-face))
     ;; Not known of what was there before it first said so.
     ((and seen (> (plist-get read :ts) 0)) (list "read" (format "read %s" (gossip-ui--when (plist-get read :ts))) 'gossip-dim-face))
     ;; A daemon from before this was known doesn't say.
     ((not (eq (plist-get msg :delivered) :json-false)) '("delivered" "delivered" gossip-dim-face))
     ((gossip-ui--outdated from to)
      (list "waits" (format "waits until %s updates gossip" (gossip-ui--name (gossip-ui--outdated from to))) 'gossip-dim-face))
     ((gossip-ui--true (plist-get them :online)) '("sending" "sending" gossip-dim-face))
     (t (list "waits" (format "waits for %s" (gossip-ui--line (or (plist-get them :name) (plist-get msg :to-name) to))) 'gossip-dim-face)))))

(defun gossip-ui--just-sent (msg)
  "MSG, which the daemon just told of.  If it went to others, that takes a while."
  (if (and (gossip-ui--sent-p msg) (not (gossip-ui--ours-p (gossip-ui--to msg))))
      (append msg (list :delivered :json-false))
    msg))

(defun gossip-ui--unread ()
  "How many messages and files want attention."
  (apply #'+ (length gossip-ui--offers)
         (mapcar (lambda (p) (or (plist-get p :unread) 0)) gossip-ui--people)))

(defun gossip-ui--mode-line ()
  "What the mode line says about new messages."
  (let ((n (gossip-ui--unread)))
    (if (or (zerop n) (not gossip-mode-line-unread))
        ""
      (concat " "
              (propertize (format "gossip %d" n)
                          'face 'gossip-accent-face
                          'help-echo "Something new in gossip"
                          'mouse-face 'mode-line-highlight
                          'local-map (let ((map (make-sparse-keymap)))
                                       (define-key map [mode-line mouse-1] #'gossip)
                                       map))))))

;;; Menus: things to do, each with the key that does it
(defvar gossip-ui--menu nil
  "What can be chosen now: (TITLE . CHOICES), see `gossip-ui--choose'.")

(defun gossip-ui--letters (names taken)
  "A key for each of NAMES: a letter of it that no other has, or else any.
Those in TAKEN stay free."
  (let ((used (copy-sequence taken)))
    (mapcar (lambda (name)
              (when-let* ((key (seq-find (lambda (c) (not (memq c used)))
                                         (append (seq-filter (lambda (c) (or (<= ?a c ?z) (<= ?0 c ?9))) (downcase name))
                                                 (number-sequence ?a ?z) (number-sequence ?3 ?9)))))
                (push key used)
                (string key)))
            names)))

(defun gossip-ui--choose (title choices)
  "Let the user do one of CHOICES, shown under TITLE at the bottom.
TITLE is a string, or a function that returns it.  Each choice is
\(KEY NAME NOTE FUNCTION [FACE]); one with nil for its KEY gets a letter."
  (let ((free (gossip-ui--letters (mapcar #'cadr (seq-remove #'car choices))
                                  (cons ?q (mapcar #'string-to-char (delq nil (mapcar #'car choices)))))))
    (setq gossip-ui--menu
          ;; ponytail: as many as there are keys
          (cons title (seq-filter #'car (mapcar (lambda (c) (if (car c) c (cons (pop free) (cdr c)))) choices))))
    (transient-setup 'gossip-ui-choose)))

(defun gossip-ui--menu-title ()
  "The title of the menu."
  (let ((title (car gossip-ui--menu)))
    (if (functionp title) (funcall title) title)))

(defun gossip-ui--menu-rows (_)
  "The choices as `transient' has them."
  (let ((rows (append (mapcar (pcase-lambda (`(,key ,name ,note ,_ ,face))
                                (list key (concat (if face (propertize name 'face face) name)
                                                  (if (string-empty-p note) "" (concat "  " (gossip-ui--dim note))))
                                      'gossip-ui-pick))
                              (cdr gossip-ui--menu))
                      '(("q" "close" transient-quit-one)))))
    ;; Before 0.4 this was done like that.
    (if (fboundp 'transient-parse-suffixes) (transient-parse-suffixes 'gossip-ui-choose rows)
      (mapcan (lambda (row) (transient--parse-child 'gossip-ui-choose row)) rows))))

(transient-define-prefix gossip-ui-choose ()
  "What can be chosen now."
  [:class transient-column :description gossip-ui--menu-title :setup-children gossip-ui--menu-rows])
(put 'gossip-ui-choose 'completion-predicate #'ignore)

(defun gossip-ui--menu-again ()
  "Show the menu again if it is there: its title says something else now."
  (when (and transient--prefix (eq (oref transient--prefix command) 'gossip-ui-choose))
    (transient--redisplay)))

(defun gossip-ui--pick (key)
  "Do what KEY does in the menu."
  (funcall (nth 3 (or (assoc key (cdr gossip-ui--menu)) (user-error "Nothing has that key")))))

(defun gossip-ui-pick ()
  "Do what the key that was pressed does in the menu."
  (interactive)
  (gossip-ui--pick (key-description (vector (seq-elt (reverse (this-command-keys-vector)) 0)))))
(put 'gossip-ui-pick 'completion-predicate #'ignore)

;;; Drawing

(defun gossip-ui--graphic-p ()
  "Whether pictures can be shown."
  (and (display-graphic-p) (image-type-available-p 'png)))

(defconst gossip-ui--colours
  '(("blue" "#8ab8ff" "#1f5fc4") ("pink" "#e9a5e0" "#a0348f") ("teal" "#79d2d6" "#0b6f76")
    ("amber" "#e8c37a" "#855500") ("green" "#b5d48a" "#466e18") ("violet" "#c3b1f5" "#6a4fc0"))
  "Colours of labels, on dark and on light.")

(defun gossip-ui--colour-face (name)
  "A face in the colour NAME, of `gossip-ui--colours', that can be read here."
  (list :foreground (nth (if (eq (frame-parameter nil 'background-mode) 'light) 2 1)
                         (or (assoc name gossip-ui--colours) (car gossip-ui--colours)))))

(defun gossip-ui--button (label action &optional help)
  "Insert a button saying LABEL that calls ACTION; HELP explains it."
  (insert-text-button label
                      'face 'gossip-button-face
                      'follow-link t
                      'help-echo help
                      'action (lambda (_) (funcall action))))

(defun gossip-ui--right (s)
  "S at the right edge of the window."
  (concat (propertize " " 'display `(space :align-to (- right ,(1+ (string-width s))))) s))

(defun gossip-ui--dim (s) (propertize s 'face 'gossip-dim-face))

(defun gossip-ui--region-of (id)
  "Where the thing with ID is drawn, as (START . END), or nil."
  (let ((pos (point-min)) found)
    (while (and pos (not found))
      (if (equal (get-text-property pos 'gossip-id) id)
          (setq found (cons pos (or (next-single-property-change pos 'gossip-id) (point-max))))
        (setq pos (next-single-property-change pos 'gossip-id))))
    found))

(defun gossip-ui--place (pos)
  "Describe POS so that it can be found again after drawing."
  (let ((id (and (< pos (point-max)) (get-text-property pos 'gossip-id))))
    (cond ((and gossip-ui--input (>= pos gossip-ui--input))
           (list 'input (- pos gossip-ui--input)))
          (id (let ((start (car (gossip-ui--region-of id))))
                (list id (- pos start) start)))
          (t (list nil pos)))))

(defun gossip-ui--find (place)
  "The position that PLACE describes now."
  (pcase-let ((`(,id ,offset ,before) place))
    (cond ((eq id 'input) (min (point-max) (+ gossip-ui--input offset)))
          ((null id) (min (point-max) offset))
          (t (if-let* ((region (or (gossip-ui--region-of id)
                                   (when-let* ((other (and gossip-ui--instead (funcall gossip-ui--instead id)))) (gossip-ui--region-of other)))))
                 (min (1- (cdr region)) (+ (car region) offset))
               (min (point-max) before))))))

(defun gossip-ui--same-p (a b)
  "Whether the texts A and B also look the same."
  ;; Not `equal-including-properties': before Emacs 29 that finds the same
  ;; face, made twice, to be different.  And `object-intervals' takes half a
  ;; minute there for a long text.
  (when (equal a b)
    (let ((pos 0) (size (length a)) (same t))
      (while (and same (< pos size))
        (let ((next (next-property-change pos a size)))
          (setq same (and (equal (text-properties-at pos a) (text-properties-at pos b))
                          (= next (next-property-change pos b size)))
                pos next)))
      same)))

(defvar-local gossip-ui--owed 0 "How far what can be undone has moved without `gossip-ui--move-undo' doing so.")

(defun gossip-ui--move-undo (by)
  "What can be undone in the line being written is BY letters further down.
While a letter waits for its accent, an input method has put the list of it
aside; then this is done before the next command."
  (setq by (+ by gossip-ui--owed))
  (if (not (listp buffer-undo-list)) (setq gossip-ui--owed by)
    (setq gossip-ui--owed 0)
    (unless (zerop by)
      (cl-loop for cell on buffer-undo-list for e = (car cell)
               do (pcase e
                    ((pred integerp) (setcar cell (+ e by)))
                    (`(,(and beg (pred integerp)) . ,(and end (pred integerp))) (setcar e (+ beg by)) (setcdr e (+ end by)))
                    (`(,(pred stringp) . ,at) (setcdr e (if (< at 0) (- at by) (+ at by))))
                    (`(nil ,_ ,_ ,beg . ,end) (setcar (nthcdr 3 e) (+ beg by)) (setcdr (nthcdr 3 e) (+ end by)))
                    (`(apply ,(pred integerp) ,beg ,end . ,_) (setcar (nthcdr 2 e) (+ beg by)) (setcar (nthcdr 3 e) (+ end by))))))))

(defun gossip-ui--moved (by)
  "The line being written is BY letters further down: tell who goes by numbers."
  (gossip-ui--move-undo by)
  (when isearch-mode (setq isearch-opoint (+ isearch-opoint by)))
  (let ((here (current-buffer)) (list (get-buffer "*Completions*")))
    (when list
      (with-current-buffer list
        (when (eq completion-reference-buffer here)
          (setq completion-base-position (mapcar (lambda (p) (if (integerp p) (+ p by) p)) completion-base-position)))))))

(defun gossip-ui--redraw (draw &optional part)
  "Call DRAW to replace what is drawn, keeping everyone's place.
With PART, only what is after that position is drawn again.
What is being written stays, and so does the way windows are scrolled:
unless they show the end, which they then still do.  Nothing at all
happens if DRAW fails, or draws what is there already."
  (save-restriction
    (widen)
    (gossip-ui--redraw-1 draw part)))

(defun gossip-ui--redraw-1 (draw part)
  "Do what `gossip-ui--redraw' says with DRAW and PART."
  (let ((here (gossip-ui--place (point)))
        (mark (and (mark t) (gossip-ui--place (mark t))))
        (windows (mapcar (lambda (w)
                           (list w (gossip-ui--place (window-point w)) (gossip-ui--place (window-start w))))
                         (get-buffer-window-list nil nil t)))
        ;; The new goes before the old, and then one of them goes.
        (from (or part (point-min)))
        (old (copy-marker (or part (point-min)) t))
        (end (copy-marker (or gossip-ui--input (point-max)) t))
        (undo buffer-undo-list) (input (and gossip-ui--input (marker-position gossip-ui--input)))
        (inhibit-read-only t)
        (inhibit-modification-hooks t)
        deactivate-mark new)
    (setq buffer-undo-list t)
    (save-excursion
      (goto-char from)
      (condition-case err
          (progn (funcall draw)
                 (setq new (buffer-substring from old)))
        (error (message "gossip: cannot draw this: %s" (error-message-string err)))))
    (when (and new gossip-ui--drawn (gossip-ui--same-p new gossip-ui--drawn))
      (setq new nil))
    (if new (delete-region old end) (delete-region from old))
    (when gossip-ui--input
      (set-marker gossip-ui--input end))
    (set-marker old nil)
    (set-marker end nil)
    (set-buffer-modified-p nil)
    (setq buffer-undo-list undo)
    (when input (gossip-ui--moved (- gossip-ui--input input)))
    (when new
      (setq gossip-ui--drawn (unless part new))
      (goto-char (gossip-ui--find here))
      (when mark
        (set-marker (mark-marker) (gossip-ui--find mark)))
      (pcase-dolist (`(,w ,point ,start) windows)
        (set-window-point w (gossip-ui--find point))
        (if (eq (car point) 'input)
            (gossip-ui--show-end w)
          (set-window-start w (gossip-ui--find start) t))))))

(defun gossip-ui--show-end (window)
  "Scroll WINDOW so that its last line is at the bottom."
  (unless noninteractive
    (with-selected-window window
      (save-excursion
        (goto-char (point-max))
        (recenter -1)))))

(defun gossip-ui--width ()
  "Columns to draw in."
  (if-let* ((w (get-buffer-window nil t))) (window-body-width w) 80))

(defun gossip-ui--draw-offer (offer indent)
  "Insert OFFER behind INDENT, with buttons."
  (let ((start (point)) (id (plist-get offer :id)))
    (insert indent (propertize (gossip-ui--line (plist-get offer :name)) 'face 'gossip-title-face)
            "  " (gossip-ui--dim (gossip-ui--size (plist-get offer :size)))
            "\n" indent
            (gossip-ui--dim (format "%s not saved until you say so."
                                    (if-let* ((agent (gossip-ui--agent-of (gossip-ui--to offer))))
                                        (format "For %s," agent)
                                      "Arrived, and")))
            "\n" indent)
    (gossip-ui--button "Save" (lambda () (gossip-ui--answer offer t)) "Save it with your other files")
    (insert "  ")
    (gossip-ui--button "Save elsewhere" (lambda () (gossip-ui--answer offer t t)) "Choose a folder for it")
    (insert "  ")
    (gossip-ui--button "Decline" (lambda () (gossip-ui--answer offer nil)) "Its sender is told")
    (insert "\n")
    (add-text-properties start (point) `(gossip-id ,(concat "offer " id) gossip-offer ,id))))

(defun gossip-ui--agent-of (id)
  "What the agent with the address ID is called, or nil for a person."
  (when-let* ((name (cadr (split-string id "/"))))
    (gossip-ui--called id name)))

(defun gossip-ui--read-person ()
  "Whom the user means: the one in this conversation, or asked for."
  (or (gossip-ui--person gossip--chat-peer-id) (gossip--read-contact)))

(defun gossip-ui--read-name (person)
  "Ask what PERSON is to be called here."
  (read-string (format "Call %s (empty: that): " (gossip-ui--line (or (plist-get person :real) (plist-get person :name))))
               (and (plist-get person :real) (gossip-ui--name person))))

;;;###autoload
(defun gossip-name-contact (person name)
  "Call PERSON, who may be an agent, NAME here; nobody else gets to know.
With an empty NAME they have their own again."
  (interactive (let ((person (gossip-ui--read-person))) (list person (gossip-ui--read-name person))))
  (gossip-ui--ask 'look/set (list :ids (vector (plist-get person :id)) :label (string-trim name)) #'ignore))

;;; Conversations

(defvar gossip-chat-mode-map
  (let ((map (make-sparse-keymap)))
    (define-key map (kbd "RET") #'gossip-chat-send)
    (define-key map (kbd "C-j") #'newline)
    (define-key map (kbd "M-RET") #'newline)
    (define-key map (kbd "S-<return>") #'newline)
    (define-key map (kbd "TAB") #'gossip-talks-turn)
    (define-key map (kbd "C-c C-t") #'gossip-trust)
    (define-key map (kbd "C-c C-n") #'gossip-listen)
    (define-key map (kbd "C-c C-w") #'gossip-copy-code)
    (define-key map (kbd "C-c C-a") #'gossip-save-offer)
    (define-key map (kbd "C-c C-o") #'gossip-save-offer-elsewhere)
    (define-key map (kbd "C-c C-d") #'gossip-decline-offer)
    (define-key map (kbd "C-c C-f") #'gossip-chat-send-file)
    (define-key map (kbd "C-c C-b") #'gossip-files)
    (define-key map (kbd "C-c C-j") #'gossip-chat)
    (define-key map (kbd "C-c C-l") #'gossip)
    (define-key map (kbd "C-c C-r") #'gossip-chat-refresh)
    (define-key map (kbd "C-c ?") #'gossip-menu)
    map)
  "Keymap for `gossip-chat-mode'.")

(define-derived-mode gossip-chat-mode nil "Gossip-Chat"
  "A conversation.  Write at the bottom; \\<gossip-chat-mode-map>\\[gossip-chat-send] sends.
\\{gossip-chat-mode-map}"
  (setq-local word-wrap t)
  (setq-local truncate-lines nil)
  (setq-local truncate-partial-width-windows nil)
  (setq-local fringe-indicator-alist '((continuation nil nil)))
  (setq header-line-format '((:eval (gossip-ui--header))))
  ;; What is copied is the text as it was written, and nothing but text.
  (setq-local filter-buffer-substring-function #'gossip-ui--copied-text)
  (add-hook 'after-change-functions #'gossip-ui--show-hint nil t)
  (add-hook 'pre-command-hook #'gossip-ui--write-at-the-end nil t))

(defun gossip-ui--copied-text (beg end &optional delete)
  "The text between BEG and END, and nothing but text; DELETE it if asked to."
  (substring-no-properties (buffer-substring--filter beg end delete)))

(defun gossip-ui--chat-name (name)
  "What the buffer of a conversation with NAME is called."
  (format "*gossip: %s*" (gossip-ui--line name)))

(defun gossip--chat-buffer (peer-id peer-name)
  "Return (creating if needed) the chat buffer for PEER-ID / PEER-NAME."
  (or (let ((buffer (gethash peer-id gossip--chat-buffers)))
        (and (buffer-live-p buffer) buffer))
      (let ((buffer (generate-new-buffer (gossip-ui--chat-name peer-name))))
        (with-current-buffer buffer
          (gossip-chat-mode)
          (setq gossip--chat-peer-id peer-id
                gossip--chat-peer-name peer-name
                gossip-ui--input (point-min-marker)
                gossip-ui--hint (make-overlay (point-max) (point-max) nil t t))
          (gossip-ui--draw-again)
          (goto-char (point-max)))
        (puthash peer-id buffer gossip--chat-buffers)
        (gossip-ui--reload peer-id t)
        buffer)))

(defun gossip-ui--reload (id &optional even-new)
  "Ask for the conversation with ID, if it is open.
One that is still being loaded is left alone unless EVEN-NEW."
  (when-let* ((buffer (gethash id gossip--chat-buffers))
              ((buffer-live-p buffer))
              ((gossip--live-p))
              ((or even-new (buffer-local-value 'gossip-ui--loaded buffer))))
    (with-current-buffer buffer
      (setq gossip-ui--loading (1+ gossip-ui--loading)))
    (gossip-ui--ask
     'msg/history (append (gossip-talks--which id) (list :limit (buffer-local-value 'gossip-ui--limit buffer)))
     (lambda (messages)
       (when (buffer-live-p buffer)
         (with-current-buffer buffer
           (unless gossip-ui--loaded
             (let ((gossip-ui--messages (append messages nil))) (gossip-talks--aim)))
           (let ((notes (seq-filter (lambda (m) (equal (plist-get m :kind) "note")) gossip-ui--messages)))
             (setq gossip-ui--messages (seq-filter #'gossip-ui--shown-p messages)
                   gossip-ui--loaded t)
             ;; Only we know of these, and when.
             (dolist (note notes)
               (let ((after (cl-position-if (lambda (m) (> (gossip-ui--ts m) (gossip-ui--ts note))) gossip-ui--messages)))
                 (setq gossip-ui--messages
                       (append (seq-take gossip-ui--messages (or after (length gossip-ui--messages))) (list note)
                               (and after (seq-drop gossip-ui--messages after)))))))
           ;; What came since we asked may be missing from the answer.
           (setq gossip-ui--messages
                 (append gossip-ui--messages
                         (seq-remove #'gossip-ui--known-p (reverse gossip-ui--late))))
           (gossip-ui--loading-ended)
           (gossip-ui--draw-again)))
       (gossip-ui--settle))
     (lambda (err)
       (when (buffer-live-p buffer)
         (with-current-buffer buffer (gossip-ui--loading-ended)))
       (message "gossip: %s" (plist-get err :message))))
    (gossip-ui--ask
     'file/list (gossip-talks--which id)
     (lambda (files)
       (when (buffer-live-p buffer)
         (with-current-buffer buffer
           (setq gossip-ui--saved
                 (mapcar (lambda (f) (cons (or (plist-get f :key) (format "%s:%s" id (plist-get f :id)))
                                           (plist-get f :path)))
                         (seq-filter (lambda (f) (and (equal (plist-get f :direction) "received")
                                                      (plist-get f :path)))
                                     files)))
           (gossip-ui--draw-again)))))))

(defun gossip-ui--loading-ended ()
  "One history less is on its way."
  (setq gossip-ui--loading (max 0 (1- gossip-ui--loading)))
  (when (zerop gossip-ui--loading)
    (setq gossip-ui--late nil)))

(defun gossip-ui--known-p (msg)
  "Whether MSG is in this conversation already."
  (seq-find (lambda (m) (equal (gossip-ui--key m) (gossip-ui--key msg))) gossip-ui--messages))

(defun gossip-ui--shown-p (msg)
  "Whether MSG belongs in a conversation; others are programs talking."
  (member (or (plist-get msg :kind) "chat") '("chat" "file" "file-declined" "doc-invite")))

(defun gossip-ui--header ()
  "The header line of a conversation."
  (let* ((person (gossip-ui--person gossip--chat-peer-id)) (talk (gossip-talks--overheard))
         (left (concat " "
                       (propertize (cond (talk (gossip-talks--title gossip--chat-peer-id))
                                         (person (gossip-ui--full-name person))
                                         (t (gossip-ui--line gossip--chat-peer-name)))
                                   'face 'gossip-peer-face)
                       "  "
                       (cond ((not (gossip--live-p)) (propertize "not connected" 'face 'gossip-warn-face))
                             (talk (gossip-ui--dim (gossip-talks--states talk)))
                             (person (gossip-ui--dim (gossip-ui--state person))))
                       (mapconcat (lambda (s) (concat "  " (propertize s 'face 'gossip-accent-face)))
                                  (if talk (gossip-talks--trusted (plist-get talk :with) (gossip-talks--address (plist-get talk :as)))
                                    (gossip-talks--trusted gossip--chat-peer-id))
                                  "")))
         (new (if-let* ((new (gossip-ui--elsewhere)))
                  (gossip-ui--right (propertize (concat new (if (and talk (gossip-talks--both-ours-p talk)) " " "  TAB "))
                                                'face 'gossip-accent-face))
                ""))
         ;; The rest gets the room that is left.
         (room (- (gossip-ui--width) (string-width left) (string-width new) 4)))
    ;; A % in here would be read as a mode line construct.
    (replace-regexp-in-string
     "%" "%%"
     (concat left
             (if (or talk (gossip-ui--human-p person) (< room 1)) ""
               (gossip-ui--dim (concat "  " (truncate-string-to-width (gossip-ui--details person) room nil nil "…"))))
             new))))

(defun gossip-ui--details (agent)
  "What tells AGENT from others."
  (let ((folder (gossip-ui--line (plist-get agent :folder))) (since (plist-get agent :since)) (own (gossip-ui--own-p agent)))
    (string-join
     (remove "" (list (cond ((gossip-ui--deaf-p agent) "sees messages only when you use it")
                            ((and own (equal (gossip-ui--state agent) "listening")) "messages wake it")
                            (t ""))
                      (gossip-ui--line (plist-get agent :about))
                      (if (string-empty-p folder) "" (abbreviate-file-name folder))
                      (if own (format "%d sent, %d received" (or (plist-get agent :sent) 0) (or (plist-get agent :received) 0)) "")
                      (if (and own (numberp since) (gossip-ui--true (plist-get agent :online)))
                          (format "running since %s" (gossip-ui--when since))
                        "")))
     " · ")))

(defun gossip-ui--elsewhere ()
  "What is new in other conversations than this, in words."
  (let ((others (seq-filter (lambda (p) (and (> (or (plist-get p :unread) 0) 0)
                                             (not (equal (plist-get p :id) gossip--chat-peer-id))))
                            gossip-ui--people))
        (offer (seq-find (lambda (o) (not (equal (gossip-ui--page o) gossip--chat-peer-id)))
                         gossip-ui--offers)))
    (cond (offer (format "%s sent %s a file" (gossip-ui--called (plist-get offer :from) (plist-get offer :from-name))
                         (or (gossip-ui--agent-of (gossip-ui--to offer)) "you")))
          ((cdr others) (format "%s and %d more wrote to you" (gossip-ui--name (car others)) (length (cdr others))))
          (others (format "%s wrote to you" (gossip-ui--name (car others)))))))

(defun gossip-ui--draw-again ()
  "Draw this conversation again."
  (gossip-ui--redraw #'gossip-ui--draw-chat)
  (gossip-ui--show-hint))

(defun gossip-ui--draw-chat ()
  "Insert the conversation, up to the line being written."
  (let ((start (point))
        (sent (seq-find #'gossip-ui--sent-p (reverse gossip-ui--messages)))
        (talk (gossip-talks--overheard))
        before day)
    (cond ((not gossip-ui--loaded) (insert (gossip-ui--dim "Loading…") "\n"))
          ((>= (length gossip-ui--messages) gossip-ui--limit)
           (gossip-ui--button "Show earlier messages" #'gossip-ui--earlier)
           (insert "\n"))
          (t (insert (gossip-ui--dim (format (cond ((and talk gossip-ui--messages) "The beginning of what %s said")
                                                   (talk "Nothing said yet between %s.")
                                                   (gossip-ui--messages "The beginning of your conversation with %s")
                                                   (t "Say hello to %s."))
                                             (gossip-ui--line gossip--chat-peer-name)))
                     "\n")))
    (seq-doseq (msg gossip-ui--messages)
      (gossip-ui--draw-message msg before day (eq msg sent))
      (setq before msg)
      ;; A line about trust says no day, so that has yet to be said.
      (unless (equal (plist-get msg :kind) "note") (setq day msg)))
    (when-let* ((person (and (not talk) (gossip-ui--person gossip--chat-peer-id)))
                ((gossip-ui--deaf-p person))
                ((gossip-ui--missed person)))
      (insert "\n  " (propertize (format "Nothing tells %s about new messages." (gossip-ui--name person)) 'face 'gossip-warn-face)
              "\n  It sees them the next time you use that session.\n  ")
      (gossip-ui--button "Make it listen" #'gossip-listen "Copy the command for that")
      (insert "\n"))
    (when-let* ((offer (gossip-ui--offer)))
      (insert "\n")
      (gossip-ui--draw-offer offer "  "))
    (insert (propertize "\n" 'face 'gossip-rule-face)
            ;; Not one of the two who can be seen talking, perhaps: say who.
            (if-let* ((to (and talk (gossip-talks--writes-to))))
                (propertize (format "To %s " (gossip-ui--name to)) 'face 'gossip-title-face)
              "")
            (propertize "› " 'face 'gossip-accent-face))
    (add-text-properties start (point)
                         '(read-only t front-sticky (read-only) rear-nonsticky t field gossip))
    (set-marker gossip-ui--input (point))))

(defun gossip-ui--mine-p (msg)
  "Whether the user wrote MSG."
  (equal (gossip-ui--from msg) gossip--node-id))

(defun gossip-ui--sent-p (msg)
  "Whether MSG went out from here: from the user, or an agent of theirs."
  (gossip-ui--ours-p (gossip-ui--from msg)))

(defun gossip-ui--who (id name)
  "Whoever has the address ID and NAME, as shown above what they say."
  (if (equal id gossip--node-id) (propertize "You" 'face 'gossip-self-face)
    (propertize (gossip-ui--called id (or name gossip--chat-peer-name)) 'face 'gossip-peer-face)))

(defun gossip-ui--rich (msg)
  "What MSG says, formatted the first time it is shown."
  (or (plist-get msg :rich)
      (let ((text (gossip-rich (gossip-ui--text (plist-get msg :body)))))
        (plist-put msg :rich text)
        text)))

(defun gossip-ui--put-missing (start end property value)
  "Give what is between START and END the PROPERTY VALUE, where it has none."
  (while (< start end)
    (let ((next (next-single-property-change start property nil end)))
      (unless (get-text-property start property)
        (put-text-property start next property value))
      (setq start next))))

(defun gossip-copy-code ()
  "Copy the code or link at point, or else the newest; again, the one before."
  (interactive nil gossip-chat-mode gossip-session-mode)
  (let* ((here (get-text-property (point) 'gossip-copy))
         (all (if here (list here)
                (mapcan #'gossip-rich-copies
                        (if (derived-mode-p 'gossip-session-mode) (gossip-sessions--texts)
                          (cl-loop for msg in (reverse gossip-ui--messages)
                                   when (equal (or (plist-get msg :kind) "chat") "chat") collect (gossip-ui--rich msg))))))
         (what (nth (setq gossip-ui--copied
                          (if (and all (eq last-command 'gossip-copy-code)) (mod (1+ gossip-ui--copied) (length all)) 0))
                    all)))
    (unless what (user-error "There is no code or link to copy here"))
    (kill-new what)
    (message "Copied: %s" (truncate-string-to-width (gossip-ui--line what) 60 nil nil t))))

(defun gossip-ui--draw-message (msg before day newest)
  "Insert MSG, which follows BEFORE; NEWEST if it is the last one sent.
DAY is the last message before it that somebody wrote."
  (if (equal (plist-get msg :kind) "note")
      (insert "\n" (propertize (format "── %s  %s ──" (format-time-string "%H:%M" (gossip-ui--ts msg)) (plist-get msg :body))
                               'face 'gossip-accent-face 'gossip-id (gossip-ui--key msg))
              "\n")
    (gossip-ui--draw-said msg before day newest)))

(defun gossip-ui--draw-said (msg before day newest)
  "Insert MSG, which somebody wrote.  For BEFORE, DAY and NEWEST see above."
  (let* ((start (point))
         (id (gossip-ui--key msg))
         (ts (gossip-ui--ts msg))
         (from (gossip-ui--from msg))
         (to (gossip-ui--to msg))
         (kind (or (plist-get msg :kind) "chat"))
         (new-day (not (and day (gossip-ui--same-day-p (gossip-ui--ts day) ts))))
         (fresh (equal id gossip-ui--fresh)))
    (when new-day
      (insert "\n" (gossip-ui--dim (concat "── " (gossip-ui--day ts) " ──")) "\n"))
    (when fresh
      (insert (if new-day "" "\n") (propertize "── New ──" 'face 'gossip-accent-face) "\n"))
    (when (or new-day fresh
              (not (equal (gossip-ui--from before) from)) (not (equal (gossip-ui--to before) to))
              (> (- ts (gossip-ui--ts before)) 300))
      (insert "\n")
      (setq start (point))
      (insert (gossip-ui--who from (plist-get msg :from-name))
              "  " (gossip-ui--dim (format-time-string "%H:%M" ts)) "\n"))
    (let ((body (point)))
      (pcase kind
        ("chat" (insert (gossip-ui--rich msg)))
        ("file" (insert (gossip-ui--dim "file  ") (gossip-ui--line (plist-get msg :body))))
        (_ (insert (gossip-ui--dim (gossip-ui--said kind (plist-get msg :body))))))
      ;; What became of it: always when that is not what one expects.
      (pcase-let ((`(,word ,words ,face) (gossip-ui--fate msg)))
        (when (and word (or newest (eq face 'gossip-warn-face) (not (member word '("delivered" "read")))))
          (insert "  " (propertize words 'face face))))
      (when-let* ((path (and (not (gossip-ui--sent-p msg)) (alist-get id gossip-ui--saved nil nil #'equal))))
        (insert "\n" (gossip-ui--dim "saved: "))
        (insert-text-button (gossip-ui--line (abbreviate-file-name path))
                            'action (lambda (_) (find-file path)) 'follow-link t))
      (insert "\n")
      (gossip-ui--put-missing body (point) 'line-prefix "  ")
      (gossip-ui--put-missing body (point) 'wrap-prefix "  "))
    (put-text-property start (point) 'gossip-id id)))

(defun gossip-ui--earlier ()
  "Load more of this conversation."
  (setq gossip-ui--limit (* 2 gossip-ui--limit))
  (gossip-ui--reload gossip--chat-peer-id))

(defun gossip-ui--draft ()
  "What is written but not sent."
  (save-restriction
    (widen)
    (buffer-substring-no-properties gossip-ui--input (point-max))))

(defun gossip-ui--show-hint (&rest _)
  "Say whom one writes to, while nothing is written."
  (when gossip-ui--hint
    (move-overlay gossip-ui--hint (point-max) (point-max))
    (overlay-put gossip-ui--hint 'after-string
                 (when-let* (((= gossip-ui--input (point-max)))
                             (name (or (plist-get (gossip-talks--writes-to) :name) gossip--chat-peer-name)))
                   (let ((hint (gossip-ui--dim (format "Message %s" (gossip-ui--line name)))))
                     ;; Or the cursor would come after it.
                     (put-text-property 0 1 'cursor t hint)
                     hint)))))

(defconst gossip-ui--writers
  '(self-insert-command yank yank-pop clipboard-yank xterm-paste quoted-insert insert-char
    newline newline-and-indent electric-newline-and-maybe-indent default-indent-new-line open-line)
  "Commands that write where the cursor is.")

(defun gossip-ui--write-at-the-end ()
  "Typing anywhere in a conversation writes on its last line."
  (gossip-ui--move-undo 0)
  (when (and (memq this-command gossip-ui--writers) (< (point) gossip-ui--input))
    ;; With `delete-selection-mode' it would replace what is between here and there.
    (deactivate-mark)
    (goto-char (point-max))))

(defun gossip-chat-send ()
  "Send what is written, or press the button at point."
  (interactive nil gossip-chat-mode)
  (let ((body (string-trim-right (gossip-ui--draft))) (to (gossip-talks--writes-to)) (buffer (current-buffer)))
    (cond
     ((button-at (point)) (push-button))
     ((< (point) gossip-ui--input) (goto-char (point-max)))
     ((string-blank-p body) (message "Nothing written yet"))
     (t
      (gossip-ensure)
      (when (and (null to) (gossip-talks--overheard))
        (user-error "%s is gone" (gossip-ui--line gossip--chat-peer-name)))
      (delete-region gossip-ui--input (point-max))
      (setq gossip-ui--back "")
      (when (gossip-talks--overheard)
        ;; The answer will be in the conversation with them.
        (gossip-ui--open (plist-get to :id))
        (setq buffer (current-buffer)))
      (gossip-ui--ask
       'msg/send (list :to gossip--chat-peer-id :kind "chat" :body body) #'ignore
       (lambda (err)
         (if (buffer-live-p buffer) (with-current-buffer buffer (gossip-ui--give-back body))
           (kill-new body))
         (message "gossip: not sent: %s" (plist-get err :message))))))))

(defun gossip-ui--give-back (text)
  "Put TEXT, which was not sent, before what is being written.
It goes after any that came back earlier."
  (save-restriction
    (widen)
    (gossip-ui--give-back-1 text)))

(defun gossip-ui--give-back-1 (text)
  "Do what `gossip-ui--give-back' says with TEXT."
  (unless (string-prefix-p gossip-ui--back (gossip-ui--draft))
    (setq gossip-ui--back ""))
  (let* ((at (if (string-empty-p gossip-ui--back) (marker-position gossip-ui--input)
               ;; Whoever went on writing at the end of those has that line whole.
               (save-excursion
                 (goto-char (+ gossip-ui--input (length gossip-ui--back)))
                 (skip-chars-forward "^\n")
                 (point))))
         ;; And goes on where they were.
         (after (and (>= (point) at) (- (point-max) (point)))))
    (save-excursion
      (goto-char at)
      (insert (if (string-empty-p gossip-ui--back) "" "\n") text)
      (setq gossip-ui--back (buffer-substring-no-properties gossip-ui--input (point)))
      (unless (or (eobp) (eq (char-after) ?\n))
        (insert "\n")))
    (when after
      (goto-char (- (point-max) after)))))

(defun gossip-chat-send-file (files)
  "Send FILES, a file or folder, to whom this conversation is with."
  (interactive (list (unless (or (gossip-ui--ours-p gossip--chat-peer-id)
                                 (and (gossip-talks--overheard)
                                      (user-error "Open the conversation with whom you want to send it")))
                       (read-file-name (format "Send %s: " gossip--chat-peer-name) nil nil t)))
               gossip-chat-mode)
  (gossip-send-file files (list :id gossip--chat-peer-id :name gossip--chat-peer-name)))

(defun gossip-chat-refresh ()
  "Load this conversation again."
  (interactive nil gossip-chat-mode)
  (gossip-ensure)
  (gossip-ui--reload gossip--chat-peer-id t))

(defun gossip-ui--open (id)
  "Show the conversation with the contact with ID."
  (pop-to-buffer-same-window
   (gossip--chat-buffer id (or (gossip-talks--title id) id)))
  (when (string-search "|" id)
    (gossip-talks--aim)
    (gossip-ui--draw-again))
  (goto-char (point-max))
  (gossip-ui--show-end (selected-window))
  (gossip-ui--settle))

;;;###autoload
(defun gossip-chat (contact)
  "Talk to CONTACT (prompted interactively)."
  (interactive (list (gossip--read-contact)))
  (unless (gossip-ui--person (plist-get contact :id))
    (push contact gossip-ui--people))
  (gossip-ui--open (plist-get contact :id)))

(defun gossip-next-new ()
  "Go to the next person with something new, or a file for you."
  (interactive)
  (let* ((new (append (mapcar #'gossip-ui--page gossip-ui--offers)
                      (mapcar (lambda (p) (plist-get p :id))
                              (seq-filter (lambda (p) (> (or (plist-get p :unread) 0) 0)) gossip-ui--people))))
         (next (seq-find (lambda (id) (not (equal id gossip--chat-peer-id))) new)))
    (cond (next (gossip-ui--open next))
          ((button-at (point)) (forward-button 1 t))
          (t (message "Nothing new")))))

;;; Files for you

(defun gossip-ui--offer ()
  "The unanswered file at point, or the oldest of this conversation."
  (if-let* ((id (get-text-property (point) 'gossip-offer)))
      (seq-find (lambda (o) (equal (plist-get o :id) id)) gossip-ui--offers)
    (seq-find (lambda (o) (equal (gossip-ui--page o) gossip--chat-peer-id)) gossip-ui--offers)))

(defun gossip-ui--answer (offer accept &optional elsewhere)
  "ACCEPT the file OFFER or not; ask for a folder if ELSEWHERE."
  (let ((dir (and elsewhere
                  (expand-file-name (read-directory-name
                                     (format "Save %s in: " (gossip-ui--line (plist-get offer :name))))))))
    (gossip-ensure)
    (gossip-ui--ask 'file/respond
                    (append (list :id (plist-get offer :id) :accept (if accept t :json-false))
                            (and dir (list :dir dir)))
                    #'ignore)))

(defun gossip-ui--answer-here (&rest how)
  "Answer the offer at point or in this conversation, as HOW says.
See `gossip-ui--answer'."
  (apply #'gossip-ui--answer (or (gossip-ui--offer) (user-error "Move to a file first")) how))

(defun gossip-save-offer ()
  "Save the file you were sent."
  (interactive nil gossip-chat-mode)
  (gossip-ui--answer-here t))

(defun gossip-save-offer-elsewhere ()
  "Save the file you were sent in a folder you choose."
  (interactive nil gossip-chat-mode)
  (gossip-ui--answer-here t t))

(defun gossip-decline-offer ()
  "Decline the file you were sent; its sender is told."
  (interactive nil gossip-chat-mode)
  (gossip-ui--answer-here nil))

;;; What the daemon says

(defvar gossip-ui--told nil "What was last said of something that was done, and when.")

(defun gossip-ui--tell (said)
  "Say what came of something: SAID.
For several things at once, it is said together."
  (let ((before (car gossip-ui--told)) (now (float-time)))
    (setq gossip-ui--told (cons (if (and before (not (equal before said)) (< (- now (cdr gossip-ui--told)) 0.5)) (concat before ".  " said) said) now))
    (message "%s" (car gossip-ui--told))))

(defun gossip-ui--ask (method params then &optional else)
  "Ask the daemon METHOD with PARAMS without waiting; call THEN or ELSE."
  ;; What is no letter, such as a byte out of a log, can't be sent.
  (setq params (mapcar (lambda (v) (if (stringp v) (replace-regexp-in-string "[\x3fff80-\x3fffff\xd800-\xdfff]" "\ufffd" v) v)) params))
  (when (gossip--live-p)
    (jsonrpc-async-request
     gossip--connection method params
     :timeout nil
     :success-fn then
     :error-fn (or else (lambda (err) (message "gossip: %s" (plist-get err :message)))))))

(defun gossip-ui--refresh (&rest _)
  "Ask what changed, once for all that happens in a moment."
  (unless gossip-ui--refresh-timer
    (setq gossip-ui--refresh-timer (run-at-time 0.05 nil #'gossip-ui--fetch))))

(defun gossip-ui--fetch ()
  "Ask who is there and what is new."
  (setq gossip-ui--refresh-timer nil)
  (gossip-ui--ask 'contact/list nil #'gossip-ui--set-people)
  (gossip-talks--fetch)
  (run-hooks 'gossip-ui-refresh-functions))

(defun gossip-ui--sorted (people)
  "PEOPLE as they are shown.
Our agents first, those that run on top; then people, with their agents
below them.  Otherwise whoever wrote last comes first."
  (let* ((ts (lambda (p) (if-let* ((last (plist-get p :last))) (gossip-ui--ts last) 0)))
         (account (lambda (p) (gossip-ui--account (plist-get p :id))))
         (rank (lambda (p) (if (and (gossip-ui--agent-p p) (not (gossip-ui--true (plist-get p :online)))) 1 0)))
         (sorted (seq-sort-by ts #'> people))
         (own (seq-sort-by rank #'< (seq-filter #'gossip-ui--own-p sorted)))
         (others (seq-remove #'gossip-ui--own-p sorted)))
    (append own
            (mapcan (lambda (id)
                      (let ((theirs (seq-filter (lambda (p) (equal (funcall account p) id)) others)))
                        (append (seq-filter #'gossip-ui--human-p theirs)
                                (seq-sort-by rank #'< (seq-filter #'gossip-ui--agent-p theirs)))))
                    (delete-dups (mapcar account others))))))

(defun gossip-ui--set-people (people)
  "Take PEOPLE as the contacts and agents, and draw what that changes."
  (setq gossip-ui--people (gossip-ui--sorted (mapcar #'gossip-ui--labelled people))
        gossip-ui--listed t)
  (maphash #'gossip-ui--rename gossip--chat-buffers)
  (gossip-ui--draw-everything)
  (gossip-ui--settle))

(defun gossip-ui--rename (id buffer)
  "Name BUFFER, the conversation with ID, after what they are called now."
  (when-let* (((buffer-live-p buffer))
              (name (gossip-talks--title id)))
    (with-current-buffer buffer
      (unless (equal name gossip--chat-peer-name)
        (setq gossip--chat-peer-name name)
        (rename-buffer (gossip-ui--chat-name name) t)))))

(defun gossip-ui--draw-everything ()
  "Draw every gossip buffer again."
  (gossip-status--draw)
  (maphash (lambda (_ buffer)
             (when (buffer-live-p buffer)
               (with-current-buffer buffer (gossip-ui--draw-again))))
           gossip--chat-buffers)
  (force-mode-line-update t))

(defun gossip-ui--looking-p (buffer)
  "Whether the user has the end of BUFFER in front of them."
  (when-let* ((w (get-buffer-window buffer 'visible)))
    (and (frame-focus-state (window-frame w))
         (with-current-buffer buffer
           (or (>= (window-point w) gossip-ui--input)
               (pos-visible-in-window-p (point-max) w))))))

(defun gossip-ui--settle (&rest _)
  "Count what is in front of the user as read."
  (maphash
   (lambda (id buffer)
     (when (buffer-live-p buffer)
       (with-current-buffer buffer
         (let* ((looking (and gossip-ui--loaded (gossip--live-p) (gossip-ui--looking-p buffer)))
                (person (gossip-ui--person id))
                (unread (or (plist-get person :unread) 0)))
           (when (and looking (> unread 0))
             (unless gossip-ui--watched
               (setq gossip-ui--fresh
                     (gossip-ui--key
                      (car (last (seq-take (seq-filter (lambda (m) (equal (gossip-ui--to m) gossip--node-id))
                                                       (reverse gossip-ui--messages))
                                           unread)))))
               (gossip-ui--draw-again))
             (plist-put person :unread 0)
             (gossip-ui--ask 'msg/markRead (list :peer-id id) #'ignore #'ignore)
             (gossip-status--draw)
             (force-mode-line-update t))
           (setq gossip-ui--watched looking)))))
   gossip--chat-buffers))

(defun gossip-ui--in-page (msg do)
  "Call DO in the conversation that MSG belongs to, if it is open."
  (when-let* ((buffer (gethash (gossip-ui--page msg) gossip--chat-buffers))
              ((buffer-live-p buffer)))
    (with-current-buffer buffer (funcall do))))

(defun gossip-ui--arrived (msg)
  "Add MSG, sent or received, to the conversation it belongs to."
  (setq msg (gossip-ui--just-sent msg))
  (gossip-ui--in-page
   msg
   (lambda ()
     (when (> gossip-ui--loading 0)
       (push msg gossip-ui--late))
     (when (and gossip-ui--loaded (not (gossip-ui--known-p msg)))
       (setq gossip-ui--messages (append gossip-ui--messages (list msg)))
       (gossip-ui--draw-again)))))

(defun gossip-ui--delivered (params)
  "They have the message PARAMS is about.  A file counts once its bytes are there."
  (let ((key (gossip-ui--key (append params (list :id (plist-get params :msg-id))))))
    (gossip-ui--in-page
     params
     (lambda ()
       (when-let* ((msg (seq-find (lambda (m) (equal (gossip-ui--key m) key))
                                  (append gossip-ui--messages gossip-ui--late))))
         (unless (equal (plist-get msg :kind) "file")
           (plist-put msg :delivered t)
           (gossip-ui--draw-again)))))))

(defun gossip-ui--offered (offer)
  "Ask about the file OFFER, where the user will see it."
  (unless (seq-find (lambda (o) (equal (plist-get o :id) (plist-get offer :id))) gossip-ui--offers)
    (gossip-ui--refresh)
    (setq gossip-ui--offers (append gossip-ui--offers (list offer)))
    (gossip-ui--draw-everything)
    (unless (or (get-buffer-window gossip-status--name 'visible)
                (gossip-ui--shown-chat-p (gossip-ui--page offer)))
      (message "gossip: %s sent %s %s (%s).  M-x gossip saves or declines it"
               (gossip-ui--called (plist-get offer :from) (plist-get offer :from-name))
               (or (gossip-ui--agent-of (gossip-ui--to offer)) "you")
               (gossip-ui--line (plist-get offer :name))
               (gossip-ui--size (plist-get offer :size))))))

(defun gossip-ui--answered (id)
  "The offer with ID has its answer, from here or another client."
  (setq gossip-ui--offers (seq-remove (lambda (o) (equal (plist-get o :id) id)) gossip-ui--offers))
  (gossip-ui--draw-everything))

(defun gossip-ui--shown-chat-p (peer-id)
  "Whether the conversation with PEER-ID is on screen."
  (when-let* ((buffer (gethash peer-id gossip--chat-buffers)))
    (and (buffer-live-p buffer) (get-buffer-window buffer 'visible))))

(defun gossip-ui--started ()
  "There is a daemon to talk to."
  (add-to-list 'global-mode-string '(:eval (gossip-ui--mode-line)) t)
  (add-hook 'window-buffer-change-functions #'gossip-ui--settle)
  (add-hook 'window-selection-change-functions #'gossip-ui--settle)
  (add-function :after after-focus-change-function #'gossip-ui--settle)
  (maphash (lambda (id _) (gossip-ui--reload id t)) gossip--chat-buffers)
  (gossip-talks--started)
  (gossip-status--started))

(defun gossip-ui--stopped ()
  "The daemon is gone.  Without it there is no telling who is online."
  (setq gossip-ui--offers nil)
  (dolist (p gossip-ui--people)
    (plist-put p :online :json-false))
  (gossip-sessions--stopped)
  (gossip-ui--draw-everything))

(provide 'gossip-ui)
;;; gossip-ui.el ends here
