;;; gossip-ui.el --- Home screen and conversations for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; `M-x gossip' shows who is there, what is new and what waits for an
;; answer.  A conversation has a line at the bottom to write on.  Everything
;; is redrawn from what the daemon last said; nothing here waits for it, as
;; most of this runs inside its notifications.
;;
;;; Code:

(require 'gossip)
(require 'gossip-rich)
(require 'button)
(require 'color)
(require 'hl-line)

(defcustom gossip-animate t
  "Whether new messages glow, agents blink, and marks take turns.
Everything that motion says is there without it, too."
  :group 'gossip :type 'boolean)

(defcustom gossip-mode-line-unread t
  "Whether the mode line says how much is new."
  :group 'gossip :type 'boolean)

(declare-function gossip-talks--agent-called "gossip-talks")
(declare-function gossip-talks--aim "gossip-talks")
(declare-function gossip-talks--draw "gossip-talks")
(declare-function gossip-talks--entries "gossip-talks")
(declare-function gossip-talks--faces "gossip-talks")
(declare-function gossip-talks--fetch "gossip-talks")
(declare-function gossip-talks--header "gossip-talks")
(declare-function gossip-talks--both-ours-p "gossip-talks")
(declare-function gossip-talks--overheard "gossip-talks")
(declare-function gossip-talks--started "gossip-talks")
(declare-function gossip-talks--title "gossip-talks")
(declare-function gossip-talks--trusted "gossip-talks")
(declare-function gossip-talks--which "gossip-talks")
(declare-function gossip-talks--writes-to "gossip-talks")
(declare-function gossip-talks-turn "gossip-talks")
(declare-function gossip-trust "gossip-talks")
(defvar gossip-talks--sections)

(defface gossip-accent-face
  '((((background dark)) :foreground "#ff583d")
    (t :foreground "#c8331d"))
  "Face for the second quote mark, and for what wants your attention."
  :group 'gossip)

(defface gossip-online-face '((t :inherit success))
  "Face for who is online and what went well." :group 'gossip)

(defface gossip-warn-face '((t :inherit warning))
  "Face for what has not arrived." :group 'gossip)

(defface gossip-dim-face '((t :inherit shadow))
  "Face for times and other details." :group 'gossip)

(defface gossip-title-face '((t :inherit bold))
  "Face for headings." :group 'gossip)

(defface gossip-badge-face
  '((t :inherit gossip-accent-face :inverse-video t :weight bold))
  "Face for the number of unread messages." :group 'gossip)

(defface gossip-button-face
  '((((class color) (min-colors 88))
     :inherit gossip-accent-face :weight bold :box (:line-width (1 . -1)))
    (t :inverse-video t))
  "Face for buttons." :group 'gossip)

(defface gossip-rule-face '((t :inherit shadow :underline t :extend t))
  "Face for the line above the one you write on." :group 'gossip)

(defface gossip-glow-face
  '((((background dark)) :background "#6b2f24" :extend t)
    (t :background "#ffd5ca" :extend t))
  "Face that what is new starts out with." :group 'gossip)

(defconst gossip-ui--home-name "*gossip*")

(defvar gossip-ui--people nil "Contacts as the daemon lists them, newest first.")
(defvar gossip-ui--offers nil "Files waiting for an answer, oldest first.")
(defvar gossip-ui--glowing nil "Alist of the id of something new to when it came.")
(defvar gossip-ui--glow-timer nil)
(defvar gossip-ui--refresh-timer nil)
(defvar gossip-ui--turn-timer nil)
(defvar gossip-ui--face-timer nil)
(defvar gossip-ui--moved nil "Alist of ids to when they were last seen to come or go.")
(defvar gossip-ui--spoke nil "Alist of ids of conversations to when something was last said there.")

(defvar gossip-ui-refresh-functions nil
  "Functions called without arguments when it is time to ask what changed.")

(defvar gossip-ui-home-functions nil
  "Functions that insert more sections at the end of the home screen.")

(defvar gossip-ui-draw-functions nil
  "Functions called without arguments when everything is drawn again.")

(defvar-local gossip-ui--messages nil "This conversation, oldest first.")
(defvar-local gossip-ui--loaded nil)
(defvar-local gossip-ui--loading 0 "How many histories were asked for and are not here.")
(defvar-local gossip-ui--late nil "What arrived since then, newest first.")
(defvar-local gossip-ui--drawn nil "What was drawn last.")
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
  "BYTES in words."
  (file-size-human-readable (or bytes 0) 'si " " "B"))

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

(defun gossip-ui--waiting (person)
  "What the agent PERSON is listening for, or nil."
  (let ((doing (plist-get person :doing)))
    (when (and (equal (plist-get doing :state) "waiting") (gossip-ui--true (plist-get person :online)))
      (let ((with (plist-get doing :with)))
        (cond ((null with) "waiting for a message")
              ((equal with gossip--node-id) "waiting for you")
              (t (format "waiting for %s" (gossip-ui--line (or (plist-get (gossip-ui--person with) :name) "somebody")))))))))

(defun gossip-ui--listening (person)
  "Whether the agent PERSON of ours, who runs, is told of new messages.
This is `yes', `no', or nil if there is no knowing."
  (when (and (gossip-ui--own-p person) (gossip-ui--true (plist-get person :online)))
    (pcase (plist-get person :listening) ('nil nil) (:json-false 'no) (_ 'yes))))

(defun gossip-ui--missed (person)
  "How many messages the agent PERSON has yet to read, or nil."
  (let ((behind (plist-get person :behind)))
    (and (numberp behind) (> behind 0) behind)))

(defun gossip-ui--waits-face (person)
  "The face for what waits for the agent PERSON: nothing may tell it."
  (if (eq (gossip-ui--listening person) 'yes) 'gossip-dim-face 'gossip-warn-face))

(defun gossip-ui--how (person)
  "How PERSON can be reached, in words."
  (let ((online (gossip-ui--true (plist-get person :online))) (last (plist-get person :last)))
    (cond ((gossip-ui--true (plist-get person :turned-away)) "hasn't added you back")
          ((gossip-ui--waiting person))
          ((cdr (assq (gossip-ui--listening person)
                      '((yes . "listening, answers by itself")
                        (no . "not listening, sees messages only when you use it")))))
          ((gossip-ui--own-p person)
           (let ((since (plist-get person :since)) (seen (plist-get person :seen)))
             (cond ((and online (numberp since)) (format "running since %s" (gossip-ui--when since)))
                   (online "running")
                   ((and (numberp seen) (> seen 0)) (format "not running, last seen %s" (gossip-ui--when seen)))
                   (t "not running"))))
          ((gossip-ui--agent-p person)
           (format "%s's agent, %s"
                   (gossip-ui--name (gossip-ui--person (gossip-ui--account (plist-get person :id))))
                   (if online "running" "not running")))
          ((not online) (if last (format "offline, last message %s" (gossip-ui--when (gossip-ui--ts last))) "offline"))
          ((equal (plist-get person :path) "relay") "online, through a relay")
          (t "online, direct"))))

(defun gossip-ui--about (person)
  "What the agent PERSON is for, and where ours works."
  (let ((folder (gossip-ui--line (plist-get person :folder))))
    (string-join (remove "" (list (gossip-ui--line (plist-get person :about))
                                  (if (string-empty-p folder) "" (abbreviate-file-name folder))))
                 " · ")))

(defun gossip-ui--dot (person)
  "A mark that says whether PERSON is there: round for people, else square."
  (let ((agent (gossip-ui--agent-p person)))
    (if (gossip-ui--true (plist-get person :online))
        (propertize (if agent "◆" "●") 'face 'gossip-online-face)
      (propertize (if agent "◇" "○") 'face 'gossip-dim-face))))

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
              (propertize (format "”“ %d" n)
                          'face 'gossip-accent-face
                          'help-echo "Something new in gossip"
                          'mouse-face 'mode-line-highlight
                          'local-map (let ((map (make-sparse-keymap)))
                                       (define-key map [mode-line mouse-1] #'gossip)
                                       map))))))

;;; Drawing

(defun gossip-ui--graphic-p ()
  "Whether pictures can be shown."
  (and (display-graphic-p) (image-type-available-p 'svg)))

(defun gossip-ui--colour (face &optional backgroundp)
  "The colour of FACE (its background if BACKGROUNDP) as #rrggbb.
Terminals don't tell theirs: those count as black and white."
  (if-let* ((rgb (color-name-to-rgb (or (if backgroundp
                                            (face-background face nil 'default)
                                          (face-foreground face nil 'default))
                                        ""))))
      (apply #'color-rgb-to-hex (append rgb '(2)))
    (if (eq (eq (frame-parameter nil 'background-mode) 'dark) (and backgroundp t))
        "#000000"
      "#ffffff")))

(defun gossip-ui--logo (height &optional k)
  "The logo as an image HEIGHT pixels high, its marks K of the way in."
  (let ((away (* 90 (expt (- 1 (or k 1)) 3))))
    (create-image
     (format "<svg xmlns='http://www.w3.org/2000/svg' width='%d' height='%d' viewBox='6 16 84 64'>\
<path transform='translate(%.1f 0)' fill='%s' d='M26 20C37 20 44 28 44 39C44 57 34 70 16 76C23 68 26 62 26 57C16 57 9 49 9 39C9 28 16 20 26 20Z'/>\
<path transform='translate(%.1f 0)' fill='%s' d='M70 76C59 76 52 68 52 57C52 39 62 26 80 20C73 28 70 34 70 39C80 39 87 47 87 57C87 68 80 76 70 76Z'/></svg>"
             (/ (* height 84) 64) height
             (- away) (gossip-ui--colour 'default)
             away (gossip-ui--colour 'gossip-accent-face))
     'svg t :ascent 'center :scale 1)))

(defconst gossip-ui--colours
  '(("blue" "#8ab8ff" "#1f5fc4") ("pink" "#e9a5e0" "#a0348f") ("teal" "#79d2d6" "#0b6f76")
    ("amber" "#e8c37a" "#855500") ("green" "#b5d48a" "#466e18") ("violet" "#c3b1f5" "#6a4fc0"))
  "Colours to tell people and agents apart, on dark and on light.")

(defun gossip-ui--shade (colour)
  "The one of COLOUR, of `gossip-ui--colours', that can be read here."
  (nth (if (eq (frame-parameter nil 'background-mode) 'light) 2 1) colour))

(defun gossip-ui--tint (id)
  "The colour of whoever has the address ID: chosen, or else always the same."
  (gossip-ui--shade
   (or (assoc (plist-get (gossip-ui--person id) :colour) gossip-ui--colours)
       (nth (mod (seq-reduce (lambda (h c) (logand (+ (* h 31) c) #xffffffff)) (or id "") 7)
                 (length gossip-ui--colours))
            gossip-ui--colours))))

(defun gossip-ui--portrait (eyes colour lines)
  "A picture LINES high in COLOUR: of an agent with EYES, or of a person if nil."
  (let ((height (* lines (frame-char-height))) (hole (gossip-ui--colour 'default t)))
    (create-image
     (concat
      (format "<svg xmlns='http://www.w3.org/2000/svg' width='%d' height='%d' viewBox='0 0 32 32'><g fill='%s'>"
              (if (= lines 1) height (* 4 (frame-char-width))) height colour)
      (if (null eyes)
          "<circle cx='16' cy='10' r='6.5'/><path d='M4 29C4 16 28 16 28 29Z'/></g>"
        (let ((x (pcase eyes ('left 7) ('right 13) (_ 10)))
              (y (if (eq eyes 'closed) 17 11)) (h (if (eq eyes 'closed) 2.5 9)))
          (format "<rect x='4' y='4' width='24' height='24' rx='4'/></g><g fill='%s'>\
<rect x='%d' y='%d' width='3.5' height='%s' rx='1'/><rect x='%s' y='%d' width='3.5' height='%s' rx='1'/></g>"
                  hole x y h (+ x 8.5) y h)))
      "</svg>")
     'svg t :ascent 'center :scale 1)))

(defun gossip-ui--mark (id)
  "A small mark for whoever has the address ID: round, or square for an agent."
  (let ((agent (string-search "/" id)) (colour (gossip-ui--tint id)))
    (propertize (if agent "◆" "●") 'face (list :foreground colour)
                'display (when (gossip-ui--graphic-p)
                           (gossip-ui--portrait (and agent 'open) colour 1)))))

(defun gossip-ui--icon (person eyes)
  "PERSON in two lines of four columns, with EYES if it is an agent."
  (let* ((on (gossip-ui--true (plist-get person :online)))
         (id (plist-get person :id))
         (agent (gossip-ui--agent-p person))
         (colour (if on (gossip-ui--tint id) (gossip-ui--colour 'gossip-dim-face)))
         (picture (when (gossip-ui--graphic-p)
                    (gossip-ui--portrait (and agent eyes) colour 2)))
         (n -1))
    (mapcar (lambda (s)
              (setq n (1+ n))
              (propertize s 'face (list :foreground colour)
                          'display (when picture (list (list 'slice 0 (* n 0.5) 1.0 0.5) picture))))
            (cond ((not agent) '(" ▆▆ " "▃▆▆▃"))
                  ((eq eyes 'closed) '("████" "█▟▙█"))
                  ((eq eyes 'left) '("▛█▜█" "▙█▟█"))
                  ((eq eyes 'right) '("█▛█▜" "█▙█▟"))
                  (t '("█▜▛█" "█▟▙█"))))))

(defun gossip-ui--face (person now)
  "What the eyes of the agent PERSON do at NOW, and until when, as a cons.
The latter is nil if that is until something happens."
  (let* ((id (plist-get person :id))
         (moved (- now (alist-get id gossip-ui--moved 0 nil #'equal)))
         (every (+ 4 (/ (mod (string-to-number (substring (md5 (or id "")) 0 4) 16) 30) 10.0))))
    (cond ((not (gossip-ui--true (plist-get person :online))) '(closed))
          ((or (not gossip-animate) (gossip-ui--human-p person)) '(open))
          ((< -1 moved 0.35) (cons 'closed (+ now 0.35)))
          ((gossip-ui--waiting person)
           (let ((step (floor now 0.9)))
             (cons (nth (mod step 4) '(left open right open)) (* 0.9 (1+ step)))))
          ;; Each blinks now and then, in its own time.
          ((< (mod now every) 0.15) (cons 'closed (+ now 0.15)))
          (t (cons 'open (* every (1+ (floor now every))))))))

(defun gossip-ui--show-faces ()
  "Move the faces of agents on the home screen; come back when they change.
What they are drawn with stays, and is only shown differently."
  (when (timerp gossip-ui--face-timer)
    (cancel-timer gossip-ui--face-timer))
  (setq gossip-ui--face-timer nil)
  (when-let* ((gossip-animate)
              (buffer (get-buffer gossip-ui--home-name))
              ((or noninteractive (get-buffer-window buffer 'visible))))
    (let ((now (float-time)) next)
      (with-current-buffer buffer
        (with-silent-modifications
          (pcase-dolist (`(,id . ,person) (append (mapcar (lambda (p) (cons (plist-get p :id) p))
                                                          (seq-filter #'gossip-ui--agent-p gossip-ui--people))
                                                  (gossip-talks--faces)))
            (when-let* ((region (gossip-ui--region-of id)))
              (let* ((face (gossip-ui--face person now))
                     (spoke (- now (alist-get id gossip-ui--spoke 0 nil #'equal)))
                     (pos (car region)))
                (when (cdr face)
                  (setq next (min (cdr face) (or next (cdr face)))))
                (dolist (part (gossip-ui--icon person (car face)))
                  (when (setq pos (text-property-any pos (cdr region) 'gossip-face t))
                    (put-text-property pos (+ pos 4) 'display
                                       (or (get-text-property 0 'display part) part))
                    (setq pos (+ pos 4))))
                (when-let* ((way (text-property-not-all (car region) (cdr region) 'gossip-way nil)))
                  (let ((lit (and (< -1 spoke 8) (mod (floor (* 6 (max 0 spoke))) 5))))
                    (when lit
                      (setq next (min (+ now 0.16) (or next (+ now 0.16)))))
                    (dotimes (i 3)
                      (let ((along (if (eq (get-text-property way 'gossip-way) 'out) i (- 2 i))))
                        (put-text-property (+ way i) (+ way i 1) 'face
                                           (if (eql along lit) 'gossip-accent-face 'gossip-dim-face)))))))))))
      (when (and next (not noninteractive))
        (setq gossip-ui--face-timer
              (run-at-time (max 0.05 (- next now)) nil #'gossip-ui--show-faces))))))

(defun gossip-ui--bar (share width &optional face)
  "A bar WIDTH columns wide, SHARE of it full, in the colour of FACE."
  (setq face (or face 'gossip-accent-face))
  (setq share (max 0.0 (min 1.0 share)))
  (if (gossip-ui--graphic-p)
      (let ((w (* width (frame-char-width))) (h (max 4 (/ (frame-char-height) 3))))
        (propertize
         "=" 'display
         (create-image
          (format "<svg xmlns='http://www.w3.org/2000/svg' width='%d' height='%d'>\
<rect width='%d' height='%d' rx='%d' fill='%s' opacity='0.25'/>\
<rect width='%d' height='%d' rx='%d' fill='%s'/></svg>"
                  w h w h (/ h 2) (gossip-ui--colour 'gossip-dim-face)
                  (round (* share w)) h (/ h 2) (gossip-ui--colour face))
          'svg t :ascent 'center :scale 1)))
    (let ((full (round (* share width))))
      (concat (propertize (make-string full ?━) 'face face)
              (propertize (make-string (- width full) ?─) 'face 'gossip-dim-face)))))

(defun gossip-ui--button (label action &optional help)
  "Insert a button saying LABEL that calls ACTION; HELP explains it."
  (insert-text-button (format " %s " label)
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
          (t (if-let* ((region (gossip-ui--region-of id)))
                 (min (1- (cdr region)) (+ (car region) offset))
               (min (point-max) before))))))

(defun gossip-ui--redraw (draw)
  "Call DRAW to replace what is drawn, keeping everyone's place.
What is being written stays, and so does the way windows are scrolled:
unless they show the end, which they then still do.  Nothing at all
happens if DRAW fails, or draws what is there already."
  (let ((here (gossip-ui--place (point)))
        (mark (and (mark t) (gossip-ui--place (mark t))))
        (windows (mapcar (lambda (w)
                           (list w (gossip-ui--place (window-point w)) (gossip-ui--place (window-start w))))
                         (get-buffer-window-list nil nil t)))
        ;; The new goes before the old, and then one of them goes.
        (old (copy-marker (point-min) t))
        (end (copy-marker (or gossip-ui--input (point-max)) t))
        (undo buffer-undo-list)
        (inhibit-read-only t)
        (inhibit-modification-hooks t)
        deactivate-mark new)
    (setq buffer-undo-list t)
    (save-excursion
      (goto-char (point-min))
      (condition-case err
          (progn (funcall draw)
                 (setq new (buffer-substring (point-min) old)))
        (error (message "gossip: cannot draw this: %s" (error-message-string err)))))
    ;; Not `equal-including-properties': before Emacs 29 that finds the same
    ;; icon, drawn twice, to be different.
    (when (and new (equal new gossip-ui--drawn)
               (equal (object-intervals new) (object-intervals gossip-ui--drawn)))
      (setq new nil))
    (if new (delete-region old end) (delete-region (point-min) old))
    (when gossip-ui--input
      (set-marker gossip-ui--input end))
    (set-marker old nil)
    (set-marker end nil)
    (set-buffer-modified-p nil)
    ;; ponytail: undo in the line being written ends at each new message;
    ;; keeping it would mean moving every recorded position.
    (setq buffer-undo-list (if (and new (not (eq undo t))) nil undo))
    (when new
      (setq gossip-ui--drawn new)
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

(defun gossip-ui--glow (id)
  "Let what has ID glow for a moment, wherever it is on screen."
  (when (and gossip-animate (not noninteractive))
    (setf (alist-get id gossip-ui--glowing nil nil #'equal) (float-time))
    (unless gossip-ui--glow-timer
      (setq gossip-ui--glow-timer (run-at-time 0 0.04 #'gossip-ui--glow-step)))))

(defun gossip-ui--glow-step ()
  "Show how much what is new still glows.
It is looked up each time, as drawing again would take an overlay with it."
  (let ((now (float-time))
        (from (color-name-to-rgb (gossip-ui--colour 'gossip-glow-face t)))
        (to (color-name-to-rgb (gossip-ui--colour 'default t))))
    (setq gossip-ui--glowing (seq-filter (lambda (g) (< (- now (cdr g)) 1)) gossip-ui--glowing))
    (dolist (w (window-list-1 nil 'nomini 'visible))
      (with-current-buffer (window-buffer w)
        (when (derived-mode-p 'gossip-home-mode 'gossip-chat-mode)
          (remove-overlays nil nil 'gossip-glow t)
          (pcase-dolist (`(,id . ,since) gossip-ui--glowing)
            (when-let* ((region (gossip-ui--region-of id)))
              (let ((o (make-overlay (car region) (cdr region))) (k (expt (- now since) 2)))
                (overlay-put o 'gossip-glow t)
                (overlay-put o 'face
                             (list :background (apply #'color-rgb-to-hex
                                                      (append (cl-mapcar (lambda (a b) (+ a (* k (- b a)))) from to) '(2)))
                                   :extend t))))))))
    (unless gossip-ui--glowing
      (cancel-timer gossip-ui--glow-timer)
      (setq gossip-ui--glow-timer nil))))

;;; Home

(autoload 'gossip-everyone "gossip-blobs" "Show everyone at once, who talks to whom, and write to several." t)
(autoload 'gossip-transfers "gossip-transfers" "Show the files that were sent and received, and how far each is." t)

(defvar gossip-home-mode-map
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map (make-composed-keymap button-buffer-map special-mode-map))
    (define-key map (kbd "RET") #'gossip-home-open)
    (define-key map (kbd "TAB") #'gossip-next-new)
    (define-key map (kbd "n") #'gossip-home-next)
    (define-key map (kbd "p") #'gossip-home-previous)
    (define-key map (kbd "a") #'gossip-save-offer)
    (define-key map (kbd "o") #'gossip-save-offer-elsewhere)
    (define-key map (kbd "d") #'gossip-decline-offer)
    (define-key map (kbd "+") #'gossip-add-contact)
    (define-key map (kbd "A") #'gossip-add-agent)
    (define-key map (kbd "t") #'gossip-my-ticket)
    (define-key map (kbd "f") #'gossip-home-send-file)
    (define-key map (kbd "F") #'gossip-home-files)
    (define-key map (kbd "x") #'gossip-home-remove)
    (define-key map (kbd "T") #'gossip-transfers)
    (define-key map (kbd "e") #'gossip-everyone)
    (define-key map (kbd "l") #'gossip-label)
    (define-key map (kbd "c") #'gossip-colour)
    (define-key map (kbd "w") #'gossip-trust)
    (define-key map (kbd "C-c C-t") #'gossip-trust)
    (define-key map (kbd "s") #'gossip-status)
    (define-key map (kbd "g") #'gossip-home-refresh)
    (define-key map (kbd "?") #'gossip-menu)
    map)
  "Keymap for `gossip-home-mode'.")

(define-derived-mode gossip-home-mode special-mode "Gossip"
  "Who is there, what is new, and what waits for an answer.
\\{gossip-home-mode-map}"
  (setq-local truncate-lines t)
  (setq-local hl-line-range-function
              (lambda () (when (get-text-property (point) 'gossip-id)
                           (cons (previous-single-property-change (1+ (point)) 'gossip-id nil (point-min))
                                 (next-single-property-change (point) 'gossip-id nil (point-max))))))
  (hl-line-mode 1)
  (add-hook 'window-size-change-functions #'gossip-ui--home-resized nil t))

(defun gossip-ui--home-buffer ()
  "The home buffer, drawn."
  (let ((buffer (get-buffer-create gossip-ui--home-name)))
    (with-current-buffer buffer
      (unless (derived-mode-p 'gossip-home-mode)
        (gossip-home-mode)
        (gossip-ui--draw-home-if-any)))
    buffer))

(defun gossip-ui--home-resized (&rest _)
  "Fit the home screen to its window."
  (gossip-ui--draw-home-if-any))

(defun gossip-ui--draw-home-if-any ()
  "Draw the home screen again, if there is one."
  (when-let* ((buffer (get-buffer gossip-ui--home-name)))
    (with-current-buffer buffer
      (gossip-ui--redraw #'gossip-ui--draw-home)
      (gossip-ui--to-item)
      (dolist (w (get-buffer-window-list nil nil t))
        (with-selected-window w (gossip-ui--to-item)))
      (when hl-line-mode (hl-line-highlight)))
    (gossip-ui--show-faces)))

(defun gossip-ui--draw-home ()
  "Insert the home screen."
  (gossip-ui--draw-logo)
  (cond
   ((not (gossip--live-p))
    (insert "\n  " (propertize "Not connected." 'face 'gossip-warn-face) "  ")
    (gossip-ui--button "Connect" #'gossip-home-refresh)
    (insert "\n"))
   ((null gossip-ui--people) (gossip-ui--draw-welcome)))
  (when gossip-ui--offers
    (gossip-ui--heading "Waiting for you")
    (dolist (offer gossip-ui--offers)
      (unless (eq offer (car gossip-ui--offers)) (insert "\n"))
      (gossip-ui--draw-offer offer "  " t)))
  (let (before)
    (pcase-dolist (`(,section ,person ,talk) (gossip-talks--entries))
      (cond ((not (eq section before)) (gossip-ui--heading (aref gossip-talks--sections section)))
            ;; Pictures have room around them, letters don't.
            ((not (gossip-ui--graphic-p)) (insert "\n")))
      (setq before section)
      (if talk (gossip-talks--draw talk) (gossip-ui--draw-person person))))
  (when-let* ((moving (gossip-ui--moving)))
    (gossip-ui--heading "Sending")
    (mapc #'gossip-ui--draw-transfer moving))
  (run-hooks 'gossip-ui-home-functions)
  (insert "\n  ")
  (dolist (hint (if gossip-ui--offers
                    '(("a" . "save") ("o" . "save elsewhere") ("d" . "decline") ("RET" . "talk") ("?" . "more"))
                  '(("RET" . "talk") ("e" . "everyone at once") ("TAB" . "next unread") ("+" . "add someone")
                    ("A" . "add an agent") ("t" . "my ticket") ("?" . "more"))))
    (insert (propertize (car hint) 'face 'gossip-title-face) " " (gossip-ui--dim (cdr hint)) "   ")))

(defun gossip-ui--heading (title)
  "Insert TITLE above a section."
  (insert "\n" (propertize (concat "  " title) 'face 'gossip-title-face) "\n"))

(defun gossip-ui--draw-logo ()
  "Insert the logo, the name, and how many are online."
  (let* ((online (lambda (list) (seq-count (lambda (p) (gossip-ui--true (plist-get p :online))) list)))
         (agents (seq-filter #'gossip-ui--own-p gossip-ui--people))
         (people (seq-filter #'gossip-ui--human-p gossip-ui--people))
         (running (funcall online agents))
         (told (delq nil (mapcar #'gossip-ui--listening agents)))
         (status (if (and gossip-ui--people (gossip--live-p))
                     (gossip-ui--dim
                      (concat (when agents
                                (concat (when told (format "%d of " (seq-count (lambda (l) (eq l 'yes)) told)))
                                        (format "%d agent%s %s, " running (if (= running 1) "" "s")
                                                (if told "listening" "running"))))
                              (format "%d of %d %sonline" (funcall online people) (length people)
                                      (if agents "people " ""))))
                   ""))
         (name (propertize "gossip" 'face 'gossip-title-face))
         (accent (lambda (s) (propertize s 'face 'gossip-accent-face))))
    (if (gossip-ui--graphic-p)
        (insert "\n  "
                (propertize "”“" 'display (gossip-ui--logo (* 2 (frame-char-height))) 'gossip-logo t)
                "  " name (gossip-ui--right status) "\n")
      (insert "\n  ██ " (funcall accent "▄▀") "\n"
              "  ▄▀ " (funcall accent "██") "  " name (gossip-ui--right status) "\n"))))

(defun gossip-ui--draw-welcome ()
  "Insert how to begin."
  (gossip-ui--heading "Welcome to gossip")
  (insert "  Two people can write to each other once each has\n  added the other's ticket.\n\n  "
          (propertize "1" 'face 'gossip-accent-face) "  Send them yours.   ")
  (gossip-ui--button "Copy my ticket" #'gossip-my-ticket)
  (insert "\n\n  " (propertize "2" 'face 'gossip-accent-face) "  Add theirs.        ")
  (gossip-ui--button "Add someone" (lambda () (call-interactively #'gossip-add-contact)))
  (insert "\n"))

(defun gossip-ui--draw-person (person)
  "Insert two lines about PERSON, who may be an agent."
  (let* ((start (point))
         (unread (or (plist-get person :unread) 0))
         (undelivered (or (plist-get person :undelivered) 0))
         (last (plist-get person :last))
         (online (gossip-ui--true (plist-get person :online)))
         (agent (gossip-ui--agent-p person))
         (about (if agent (gossip-ui--about person) ""))
         (icon (mapcar (lambda (s) (propertize s 'gossip-face (or agent 'still)))
                       (gossip-ui--icon person (if online 'open 'closed))))
         (room (- (gossip-ui--width) 12))
         (cut (lambda (s width) (truncate-string-to-width s (max 20 width) nil nil t))))
    (insert "  " (car icon) " " (gossip-ui--dot person) " "
            (propertize (gossip-ui--name person)
                        'face (if (or (> unread 0) online) 'gossip-title-face 'default)))
    (when-let* ((real (plist-get person :real)))
      (insert "  " (gossip-ui--dim (gossip-ui--line real))))
    (when (> unread 0)
      (insert "  " (propertize (format " %d " unread) 'face 'gossip-badge-face)))
    (when (and last (not (string-empty-p about)))
      (insert "  " (gossip-ui--dim (funcall cut about (- room (current-column) 4)))))
    (pcase (gossip-ui--listening person)
      ('yes (insert (gossip-ui--right (propertize "listening" 'face 'gossip-online-face))))
      ('no (insert (gossip-ui--right (propertize "not listening" 'face 'gossip-warn-face))))
      (_ (when last (insert (gossip-ui--right (gossip-ui--dim (gossip-ui--when (gossip-ui--ts last))))))))
    (insert "\n  " (cadr icon) "   "
            (cond
             ((gossip-ui--true (plist-get person :turned-away))
              (gossip-ui--dim "hasn't added you back"))
             ((and (> undelivered 0) (= unread 0))
              (propertize (format "%d not delivered yet" undelivered) 'face 'gossip-warn-face))
             ((and agent (gossip-ui--waiting person)))
             ((and (= unread 0) (gossip-ui--missed person))
              (propertize (format "%d it hasn't read" (gossip-ui--missed person)) 'face (gossip-ui--waits-face person)))
             (last
              (let ((before (if (gossip-ui--true (plist-get last :mine)) (gossip-ui--dim "You: ") "")))
                (concat before
                        (propertize (funcall cut (gossip-ui--said (plist-get last :kind) (plist-get last :body))
                                             (- room (string-width before) 5))
                                    'face (if (> unread 0) 'default 'gossip-dim-face)))))
             ((not (string-empty-p about)) (gossip-ui--dim about))
             (t (gossip-ui--dim "no messages yet")))
            "\n")
    (add-text-properties start (point) `(gossip-id ,(plist-get person :id) gossip-person ,(plist-get person :id)))))

(defun gossip-ui--width ()
  "Columns to draw in."
  (if-let* ((w (get-buffer-window nil t))) (window-body-width w) 80))

(defun gossip-ui--draw-offer (offer indent named)
  "Insert OFFER behind INDENT, with buttons; say who sent it if NAMED."
  (let ((start (point)) (id (plist-get offer :id)))
    (insert indent (propertize (gossip-ui--line (plist-get offer :name)) 'face 'gossip-title-face)
            "  " (gossip-ui--dim (gossip-ui--size (plist-get offer :size)))
            (if named
                (gossip-ui--dim (format "  from %s" (gossip-ui--called (plist-get offer :from) (plist-get offer :from-name))))
              "")
            "\n" indent
            (gossip-ui--dim (format "%s not saved until you say so."
                                    (if-let* ((agent (gossip-ui--agent-of (gossip-ui--to offer))))
                                        (format "For %s," agent)
                                      "Arrived, and")))
            "\n" indent)
    (gossip-ui--button "Save" (lambda () (gossip-ui--answer offer t)) "Save it with your other files")
    (insert " ")
    (gossip-ui--button "Save elsewhere" (lambda () (gossip-ui--answer offer t t)) "Choose a folder for it")
    (insert " ")
    (gossip-ui--button "Decline" (lambda () (gossip-ui--answer offer nil)) "Its sender is told")
    (insert "\n")
    (add-text-properties start (point) `(gossip-id ,(concat "offer " id)
                                         gossip-offer ,id gossip-person ,(gossip-ui--page offer)))))

(defun gossip-ui--agent-of (id)
  "What the agent with the address ID is called, or nil for a person."
  (when-let* ((name (cadr (split-string id "/"))))
    (gossip-ui--called id name)))

(defun gossip-ui--moving ()
  "Transfers under way or about to be, and those that ended moments ago."
  (seq-filter (lambda (tr)
                (or (member (plist-get tr :state) '("preparing" "sending"))
                    (and (equal (plist-get tr :state) "waiting")
                         (gossip-ui--true (plist-get (gossip-ui--person (plist-get tr :to)) :online)))
                    (when-let* ((ended (plist-get tr :ended)))
                      (< (- (float-time) ended) 10))))
              (hash-table-values gossip--transfers)))

(defun gossip-ui--draw-transfer (tr)
  "Insert how far the transfer TR is."
  (let* ((state (plist-get tr :state))
         (size (max 1 (or (plist-get tr :size) 0)))
         (sent (if (equal state "done") size (or (plist-get tr :sent) 0)))
         (began (plist-get tr :began))
         (seconds (and began (- (or (plist-get tr :ended) (float-time)) (car began)))))
    (insert "  " (if-let* ((agent (gossip-ui--agent-of (gossip-ui--from tr)))) (concat agent ": ") "")
            (gossip-ui--line (plist-get tr :name))
            (gossip-ui--dim (format " to %s" (gossip-ui--called (plist-get tr :to) (plist-get tr :to-name)))) "\n  "
            (gossip-ui--bar (/ (float sent) size) 30) "  "
            (pcase state
              ("done" (propertize "✓ sent" 'face 'gossip-online-face))
              ("failed" (propertize (gossip-ui--line (plist-get tr :error)) 'face 'gossip-warn-face))
              ("sending" (format "%d%%" (/ (* 100 sent) size)))
              (_ state))
            "  "
            (gossip-ui--dim
             (concat (unless (member state '("done" "failed"))
                       (format "%s of " (gossip-ui--size sent)))
                     (gossip-ui--size (plist-get tr :size))
                     (when (and seconds (> seconds 0.5) (equal state "sending"))
                       (format ", %s/s" (gossip-ui--size (round (/ (max 0 (- sent (cdr began))) seconds)))))))
            "\n")))

(defun gossip-ui--transfer-updated (old new)
  "Return NEW, a transfer, with what we keep about OLD."
  (let ((state (plist-get new :state)))
    (setq new (plist-put new :began (or (plist-get old :began)
                                        (and (equal state "sending")
                                             (cons (float-time) (or (plist-get new :sent) 0))))))
    (when (member state '("done" "failed"))
      (setq new (plist-put new :ended (or (plist-get old :ended) (float-time))))
      (unless (plist-get old :ended)
        (run-at-time 10.5 nil #'gossip-ui--draw-home-if-any)
        (gossip-ui--reload (gossip-ui--page new))))
    new))

(defun gossip-ui--here ()
  "The contact at point."
  (or (gossip-ui--person (get-text-property (point) 'gossip-person))
      (user-error "Move to a person first")))

(defun gossip-home-open ()
  "Talk to the person at point, or press the button there."
  (interactive)
  (cond ((button-at (point)) (push-button))
        ;; A document: its row has the one button.
        ((get-text-property (point) 'gossip-talk)
         (gossip-ui--open (get-text-property (point) 'gossip-talk)))
        ((and (get-text-property (point) 'gossip-id) (not (get-text-property (point) 'gossip-person)))
         (push-button (next-button (point))))
        ;; An offer to an agent leads to that agent's conversation.
        (t (gossip-ui--open (or (get-text-property (point) 'gossip-person) (plist-get (gossip-ui--here) :id))))))

(defun gossip-ui--items ()
  "Where each person, offer and document starts."
  (let ((pos (point-min)) starts)
    (while pos
      (when (get-text-property pos 'gossip-id) (push pos starts))
      (setq pos (next-single-property-change pos 'gossip-id)))
    (nreverse starts)))

(defun gossip-ui--to-item ()
  "Move to an item, or stay on a button."
  (unless (or (get-text-property (point) 'gossip-id) (button-at (point)))
    (let ((items (gossip-ui--items)))
      (goto-char (or (car (last (seq-filter (lambda (pos) (< pos (point))) items)))
                     (car items)
                     (point))))))

(defun gossip-home-next ()
  "Move to the next person or offer."
  (interactive)
  (goto-char (or (seq-find (lambda (pos) (> pos (point))) (gossip-ui--items)) (point))))

(defun gossip-home-previous ()
  "Move to the previous person or offer, or to the start of this one."
  (interactive)
  (goto-char (or (car (last (seq-filter (lambda (pos) (< pos (point))) (gossip-ui--items)))) (point))))

(defun gossip-home-send-file ()
  "Send the person at point a file or folder."
  (interactive)
  (let ((person (gossip-ui--here)))
    (when (gossip-ui--own-p person)
      (gossip-send-file nil person))
    (gossip-send-file (read-file-name (format "Send %s: " (gossip-ui--name person)) nil nil t) person)))

(defun gossip-home-files ()
  "Browse the files exchanged with the person at point."
  (interactive)
  (gossip-files (gossip-ui--here)))

(defun gossip-home-remove ()
  "Forget the person at point."
  (interactive)
  (gossip-remove-contact (gossip-ui--here)))

(defun gossip-ui--read-person ()
  "Whom the user means: the one at point, in this conversation, or asked for."
  (or (gossip-ui--person (or (get-text-property (point) 'gossip-person) gossip--chat-peer-id))
      (gossip--read-contact)))

;;;###autoload
(defun gossip-label (person label)
  "Call PERSON, who may be an agent, LABEL here; nobody else gets to know.
With an empty LABEL they have their own name again."
  (interactive
   (let ((person (gossip-ui--read-person)))
     (list person
           (read-string (format "Label for %s (empty: none): "
                                (gossip-ui--line (or (plist-get person :real) (plist-get person :name))))
                        (and (plist-get person :real) (gossip-ui--name person))))))
  (gossip-ui--ask 'look/set (list :ids (vector (plist-get person :id)) :label (string-trim label)) #'ignore))

;;;###autoload
(defun gossip-colour (people colour)
  "Show PEOPLE, a list, in COLOUR, a name of `gossip-ui--colours'.
Anything else gives them back the colour they had by themselves."
  (interactive (let ((person (gossip-ui--read-person)))
                 (list (list person) (gossip-ui--read-colour (gossip-ui--name person)))))
  (gossip-ui--ask 'look/set (list :ids (vconcat (mapcar (lambda (p) (plist-get p :id)) people))
                                  :colour (if (assoc colour gossip-ui--colours) colour ""))
                  #'ignore))

(defun gossip-ui--read-colour (whose)
  "Ask for the colour of WHOSE name."
  (completing-read (format "Colour of %s: " whose)
                   (append (mapcar (lambda (c) (propertize (car c) 'face (list :foreground (gossip-ui--shade c))))
                                   gossip-ui--colours)
                           '("automatic"))
                   nil t))

(defun gossip-home-refresh ()
  "Ask the daemon again, starting it if it is gone."
  (interactive)
  (gossip-ensure)
  (gossip-ui--fetch))

;;;###autoload
(defun gossip ()
  "Show who is there, what is new and what waits for an answer."
  (interactive)
  (gossip-ensure)
  (let ((new (not (get-buffer gossip-ui--home-name))))
    (pop-to-buffer-same-window (gossip-ui--home-buffer))
    (gossip-ui--fetch)
    (when (and new gossip-animate (gossip-ui--graphic-p))
      (gossip-ui--bring-in-logo (current-buffer) (float-time)))))

(defun gossip-ui--bring-in-logo (buffer start)
  "Move the marks of the logo in BUFFER to their places, from START on."
  (let ((k (min 1.0 (/ (- (float-time) start) 0.6))))
    (when (buffer-live-p buffer)
      (with-current-buffer buffer
        (when-let* ((pos (text-property-any (point-min) (point-max) 'gossip-logo t)))
          (with-silent-modifications
            (put-text-property pos (+ pos 2) 'display (gossip-ui--logo (* 2 (frame-char-height)) k)))))
      (when (< k 1)
        (run-at-time 0.03 nil #'gossip-ui--bring-in-logo buffer start)))))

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
  (setq-local fringe-indicator-alist '((continuation nil nil)))
  (setq header-line-format '((:eval (gossip-ui--header))))
  ;; What is copied is the text as it was written, and nothing but text.
  (setq-local filter-buffer-substring-function
              (lambda (beg end &optional delete)
                (substring-no-properties (buffer-substring--filter beg end delete))))
  (add-hook 'after-change-functions #'gossip-ui--show-hint nil t)
  (add-hook 'pre-command-hook #'gossip-ui--write-at-the-end nil t))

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
  (let ((person (gossip-ui--person gossip--chat-peer-id)) (talk (gossip-talks--overheard)))
    ;; A % in here would be read as a mode line construct.
    (replace-regexp-in-string
     "%" "%%"
     (concat " "
             (if talk (gossip-talks--header talk)
               (concat (gossip-ui--mark gossip--chat-peer-id) " "
                       (propertize (if person (gossip-ui--full-name person) (gossip-ui--line gossip--chat-peer-name))
                                   'face 'gossip-peer-face)))
             "   "
             (unless talk
               (mapconcat (lambda (s) (concat (propertize s 'face 'gossip-accent-face) (gossip-ui--dim " · ")))
                          (gossip-talks--trusted gossip--chat-peer-id) ""))
             (cond ((not (gossip--live-p))
                    (propertize "not connected" 'face 'gossip-warn-face))
                   (person (concat (gossip-ui--dot person) " " (gossip-ui--dim (gossip-ui--how person)))))
             (when (gossip-ui--agent-p person)
               (gossip-ui--dim (concat "   " (gossip-ui--metadata person))))
             (when-let* ((new (gossip-ui--elsewhere)))
               (gossip-ui--right (propertize (concat new (if (and talk (gossip-talks--both-ours-p talk)) " " "  TAB "))
                                            'face 'gossip-accent-face)))))))

(defun gossip-ui--metadata (person)
  "What tells the agent PERSON from others."
  (let ((sessions (or (plist-get person :sessions) 0)))
    (string-join
     (remove "" (list (gossip-ui--line (plist-get person :program))
                      (gossip-ui--about person)
                      (if (> sessions 1) (format "%d sessions" sessions) "")
                      (if (gossip-ui--own-p person)
                          (format "%d sent, %d received" (or (plist-get person :sent) 0) (or (plist-get person :received) 0))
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
  (gossip-ui--show-hint)
  (gossip-ui--keep-turning))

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
          (t (insert (gossip-ui--dim (format (cond ((and talk gossip-ui--messages) "The beginning of %s")
                                                   (talk "Nothing said yet: %s")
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
                ((eq (gossip-ui--listening person) 'no))
                ((gossip-ui--missed person)))
      (insert "\n  " (propertize (format "Nothing tells %s about new messages." (gossip-ui--name person)) 'face 'gossip-warn-face)
              "\n  It sees them the next time you use that session.\n  ")
      (gossip-ui--button "Make it listen" #'gossip-listen "Copy the command for that")
      (insert "\n"))
    (when-let* ((offer (gossip-ui--offer)))
      (insert "\n")
      (gossip-ui--draw-offer offer "  " nil))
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
  (concat (when (string-match-p "[/|]" gossip--chat-peer-id)
            (concat (gossip-ui--mark id) " "))
          (cond ((equal id gossip--node-id) (propertize "You" 'face 'gossip-self-face))
                ((string-match-p "[/|]" gossip--chat-peer-id)
                 (propertize (gossip-ui--called id (or name gossip--chat-peer-name))
                             'face (list :foreground (gossip-ui--tint id) :weight 'bold)))
                (t (propertize (gossip-ui--line gossip--chat-peer-name) 'face 'gossip-peer-face)))))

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
  (interactive nil gossip-chat-mode)
  (let* ((here (get-text-property (point) 'gossip-copy))
         (all (if here (list here)
                (cl-loop for msg in (reverse gossip-ui--messages)
                         when (equal (or (plist-get msg :kind) "chat") "chat")
                         append (gossip-rich-copies (gossip-ui--rich msg)))))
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
         (sent (gossip-ui--sent-p msg))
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
        ("file" (insert (if sent (propertize "↑ " 'face 'gossip-accent-face)
                          (propertize "↓ " 'face 'gossip-online-face))
                        (propertize (gossip-ui--line (plist-get msg :body)) 'face 'gossip-title-face)))
        (_ (insert (gossip-ui--dim (gossip-ui--said kind (plist-get msg :body))))))
      (when (gossip-ui--true (plist-get msg :held))
        (insert "\n" (gossip-ui--dim (format "Held back: %s talks only to others in its group"
                                             (gossip-ui--called to (plist-get msg :to-name))))))
      (when (and sent (not (equal kind "file-declined")))
        (gossip-ui--draw-marks msg newest))
      (when-let* ((path (and (not sent) (alist-get id gossip-ui--saved nil nil #'equal))))
        (insert "\n" (gossip-ui--dim "saved: "))
        (insert-text-button (gossip-ui--line (abbreviate-file-name path))
                            'action (lambda (_) (find-file path)) 'follow-link t))
      (insert "\n")
      (gossip-ui--put-missing body (point) 'line-prefix "  ")
      (gossip-ui--put-missing body (point) 'wrap-prefix "  "))
    (put-text-property start (point) 'gossip-id id)))

(defun gossip-ui--draw-marks (msg newest)
  "Insert how far MSG got; in words too, if it is the NEWEST or failed.
One mark: on its way.  Both: they have it."
  ;; A daemon from before this was known doesn't say.
  (let* ((there (not (eq (plist-get msg :delivered) :json-false)))
         (to (gossip-ui--to msg))
         (them (or (gossip-ui--person to) (gossip-ui--person (gossip-ui--account to))
                   (gossip-ui--person gossip--chat-peer-id)))
         (person (gossip-ui--person (gossip-ui--account to)))
         ;; Their gossip is too old for what agents write or get.
         (held (and (gossip-ui--true (plist-get person :outdated))
                    (or (gossip-ui--agent-of to) (gossip-ui--agent-of (gossip-ui--from msg)))))
         (online (and (not held) (gossip-ui--true (plist-get them :online))))
         ;; An agent of ours says how far it has read; nobody else does.
         (agent (and (equal (gossip-ui--from msg) gossip--node-id) (gossip-ui--own-p them) (plist-get them :behind) them))
         (read (plist-get agent :read))
         (seen (and read (>= (plist-get read :upto)
                             (string-to-number (string-remove-prefix "m" (format "%s" (plist-get msg :id)))))))
         ;; Not known of what was there before it first said so.
         (at (and seen (> (plist-get read :ts) 0) (plist-get read :ts)))
         (failed (plist-get msg :failed)))
    (insert "  ")
    (if (stringp failed)
        (insert (propertize (gossip-ui--line failed) 'face 'gossip-warn-face))
      (insert (propertize "”" 'face 'bold 'gossip-turn (and (not there) online))
              (propertize "“" 'face (if there 'gossip-accent-face 'gossip-dim-face)
                          'gossip-turn (and (not there) online)))
      (when (or newest (and agent (not seen)))
        (insert (propertize
                 (cond (at (format " read %s" (gossip-ui--when at)))
                       ((and agent (not seen)) " not read yet")
                       (there " delivered")
                       (held (format " waits until %s updates gossip" (gossip-ui--name person)))
                       (online " sending")
                       (t (format " waiting for %s" (gossip-ui--line (or (plist-get them :name) gossip--chat-peer-name)))))
                 'face (if (and agent (not seen)) (gossip-ui--waits-face agent) 'gossip-dim-face)))))))

(defun gossip-ui--keep-turning ()
  "Let the marks of messages on their way take turns, while there are any."
  (when (and gossip-animate (not gossip-ui--turn-timer) (not noninteractive)
             (text-property-any (point-min) (point-max) 'gossip-turn t))
    (setq gossip-ui--turn-timer (run-at-time 0.25 0.25 #'gossip-ui--turn))))

(defun gossip-ui--turn ()
  "Swap the marks of messages on their way in the chats on screen."
  (let ((second (cl-oddp (floor (* 4 (float-time))))) any)
    (maphash
     (lambda (_ buffer)
       (when (and (buffer-live-p buffer) (get-buffer-window buffer 'visible))
         (with-current-buffer buffer
           (let ((pos (point-min)))
             (with-silent-modifications
               (while (setq pos (text-property-any pos (point-max) 'gossip-turn t))
                 (setq any t)
                 (put-text-property pos (1+ pos) 'face (if second 'gossip-dim-face 'bold))
                 (put-text-property (1+ pos) (+ pos 2) 'face (if second 'gossip-accent-face 'gossip-dim-face))
                 (setq pos (+ pos 2))))))))
     gossip--chat-buffers)
    (unless any
      (cancel-timer gossip-ui--turn-timer)
      (setq gossip-ui--turn-timer nil))))

(defun gossip-ui--earlier ()
  "Load more of this conversation."
  (setq gossip-ui--limit (* 2 gossip-ui--limit))
  (gossip-ui--reload gossip--chat-peer-id))

(defun gossip-ui--draft ()
  "What is written but not sent."
  (buffer-substring-no-properties gossip-ui--input (point-max)))

(defun gossip-ui--show-hint (&rest _)
  "Say whom one writes to, while nothing is written."
  (when gossip-ui--hint
    (move-overlay gossip-ui--hint (point-max) (point-max))
    (overlay-put gossip-ui--hint 'after-string
                 (when (= gossip-ui--input (point-max))
                   (let ((hint (gossip-ui--dim (format "Message %s" (gossip-ui--line (or (plist-get (gossip-talks--writes-to) :name)
                                                                                               gossip--chat-peer-name))))))
                     ;; Or the cursor would come after it.
                     (put-text-property 0 1 'cursor t hint)
                     hint)))))

(defun gossip-ui--write-at-the-end ()
  "Typing anywhere in a conversation writes on its last line."
  (when (and (memq this-command '(self-insert-command yank)) (< (point) gossip-ui--input))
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
         (when (buffer-live-p buffer)
           (with-current-buffer buffer
             (gossip-ui--give-back body)))
         (message "gossip: not sent: %s" (plist-get err :message))))))))

(defun gossip-ui--give-back (text)
  "Put TEXT, which was not sent, before what is being written.
It goes after any that came back earlier."
  (unless (string-prefix-p gossip-ui--back (gossip-ui--draft))
    (setq gossip-ui--back ""))
  (let* ((at (+ gossip-ui--input (length gossip-ui--back)))
         ;; Whoever is writing goes on where they were.
         (after (and (>= (point) gossip-ui--input) (- (point-max) (max at (point))))))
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
  (interactive nil gossip-chat-mode gossip-home-mode)
  (gossip-ui--answer-here t))

(defun gossip-save-offer-elsewhere ()
  "Save the file you were sent in a folder you choose."
  (interactive nil gossip-chat-mode gossip-home-mode)
  (gossip-ui--answer-here t t))

(defun gossip-decline-offer ()
  "Decline the file you were sent; its sender is told."
  (interactive nil gossip-chat-mode gossip-home-mode)
  (gossip-ui--answer-here nil))

;;; What the daemon says

(defun gossip-ui--ask (method params then &optional else)
  "Ask the daemon METHOD with PARAMS without waiting; call THEN or ELSE."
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
  (let ((known gossip-ui--people) (now (float-time)))
    (setq gossip-ui--people (gossip-ui--sorted (mapcar #'gossip-ui--labelled people)))
    (maphash #'gossip-ui--rename gossip--chat-buffers)
    (when known
      (dolist (p gossip-ui--people)
        (let* ((id (plist-get p :id))
               (was (seq-find (lambda (o) (equal (plist-get o :id) id)) known)))
          (when (and (gossip-ui--true (plist-get p :online))
                     (not (gossip-ui--true (plist-get was :online))))
            (setf (alist-get id gossip-ui--moved nil nil #'equal) now)
            (gossip-ui--glow id))))))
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
  (gossip-ui--draw-home-if-any)
  (maphash (lambda (_ buffer)
             (when (buffer-live-p buffer)
               (with-current-buffer buffer (gossip-ui--draw-again))))
           gossip--chat-buffers)
  (run-hooks 'gossip-ui-draw-functions)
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
             (gossip-ui--draw-home-if-any)
             (force-mode-line-update t))
           (setq gossip-ui--watched looking)))))
   gossip--chat-buffers)
  (when (timerp gossip-ui--face-timer)
    (gossip-ui--show-faces)))

(defun gossip-ui--in-page (msg do)
  "Call DO in the conversation that MSG belongs to, if it is open."
  (when-let* ((buffer (gethash (gossip-ui--page msg) gossip--chat-buffers))
              ((buffer-live-p buffer)))
    (with-current-buffer buffer (funcall do))))

(defun gossip-ui--arrived (msg)
  "Add MSG, sent or received, to the conversation it belongs to."
  ;; Between you and your agents nothing has to travel.
  (when (and (gossip-ui--sent-p msg) (not (gossip-ui--ours-p (gossip-ui--to msg))))
    (setq msg (append msg (list :delivered :json-false))))
  (gossip-ui--in-page
   msg
   (lambda ()
     (when (> gossip-ui--loading 0)
       (push msg gossip-ui--late))
     (when (and gossip-ui--loaded (not (gossip-ui--known-p msg)))
       (setq gossip-ui--messages (append gossip-ui--messages (list msg)))
       (gossip-ui--glow (gossip-ui--key msg))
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
    (gossip-ui--glow (concat "offer " (plist-get offer :id)))
    (gossip-ui--draw-everything)
    (unless (or (get-buffer-window gossip-ui--home-name 'visible)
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
  (gossip-ui--ask 'transfer/list nil
                  (lambda (transfers)
                    (seq-doseq (tr transfers) (puthash (plist-get tr :id) tr gossip--transfers))
                    (gossip-ui--draw-home-if-any)))
  (maphash (lambda (id _) (gossip-ui--reload id t)) gossip--chat-buffers)
  (gossip-talks--started)
  (gossip-ui--fetch))

(defun gossip-ui--stopped ()
  "The daemon is gone.  Without it there is no telling who is online."
  (setq gossip-ui--offers nil)
  (dolist (p gossip-ui--people)
    (plist-put p :online :json-false))
  (gossip-ui--draw-everything))

(provide 'gossip-ui)
;;; gossip-ui.el ends here
